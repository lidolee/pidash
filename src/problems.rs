//! What is currently wrong, in words for laypeople (`GET /api/v1/problems`).
//!
//! A background task collects the state ([`Facts`]) every minute, and immediately on reports
//! from the engine, and [`assess`] evaluates it as a pure function. The endpoint only returns
//! the last result. Within [`LEAD`] before an announcement the grace periods do not apply, so
//! anything that would prevent it is visible in time.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use axum::extract::State;
use axum::Json;
use chrono::{DateTime, TimeZone, Utc};
use parking_lot::RwLock;
use serde::Serialize;

use crate::announce::sound_there;
use crate::audio::{Fault, Outcome, Record};
use crate::clock_trust::{self, ClockState};
use crate::{audio, backup, db, health, setup, storage, AppState};

/// Time between checks.
const EVERY: Duration = Duration::from_secs(60);
/// Period before an announcement without grace periods (one check more than 10 minutes, so the
/// warning is up by then at the latest).
pub const LEAD: i64 = 11 * 60;
/// Grace period for the output device (startup, PipeWire restart).
const OUTPUT_GRACE: Duration = Duration::from_secs(30);
/// Grace period for the output and its speakers (startup, Bluetooth reconnect).
const SPEAKER_GRACE: Duration = Duration::from_secs(5 * 60);
/// Below this the downloader stops loading (`downloader::fetch`).
const DISK_WARN: u64 = 2 << 30;
/// Below this even the database is at risk.
const DISK_ERROR: u64 = 200 << 20;
/// The backup runs daily.
const BACKUP_MAX_AGE: Duration = Duration::from_secs(3 * 86_400);
/// Disk and backup change slowly: only on every nth check.
const SLOW_EVERY: u32 = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Error,
    Warn,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Problem {
    pub id: &'static str,
    pub level: Level,
    pub text: String,
    pub hint: Option<&'static str>,
}

/// What a plugin that announces something contributes to the list.
#[derive(Debug, Default)]
pub struct Report {
    /// Something starts within [`LEAD`]: the sentence that it will not be heard, for problems with
    /// the sound.
    pub unheard: Option<String>,
    /// What will prevent an announcement. Listed before problems with the sound.
    pub causes: Vec<Problem>,
    /// What has already gone wrong. Listed after them.
    pub missed: Vec<Problem>,
}

/// Last result, shared with the endpoint.
pub type Shared = Arc<RwLock<Vec<Problem>>>;

/// The current state.
struct Facts {
    clock: ClockState,
    /// Does a plugin play something at set times?
    announces: bool,
    /// Last synchronization as a readable date.
    last_synced: Option<String>,
    /// From the plugins.
    report: Report,
    /// How long it has been missing (`None` = present).
    output_down: Option<Duration>,
    /// The output does not say whether its speaker is there.
    server_down: Option<Duration>,
    /// What it tells the owner then, if anything.
    server_problem: Option<Problem>,
    speaker_down: Option<Duration>,
    disk_free: Option<u64>,
    /// Age of the newest backup; `None` = fine or not due yet.
    backup: Option<BackupState>,
    /// What the plugins report.
    plugins: Vec<Problem>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BackupState {
    Missing,
    Age(Duration),
}

/// Evaluates the state (pure function). Errors first.
fn assess(f: &Facts) -> Vec<Problem> {
    let mut out = Vec::new();
    let mut add = |id, level, text: String, hint| {
        out.push(Problem {
            id,
            level,
            text,
            hint,
        });
    };
    let soon = f.report.unheard.as_ref();
    // Grace period over, or an announcement coming up?
    let due = |down: Option<Duration>, grace| down.is_some_and(|d| d >= grace || soon.is_some());
    // Say which announcement would be missed next.
    let affects = |text: &str| match soon {
        Some(unheard) => format!("{text} {unheard}"),
        None => text.to_string(),
    };

    match f.clock {
        ClockState::Synced => {}
        ClockState::Trusted => add(
            "clock",
            Level::Warn,
            match (&f.last_synced, f.announces) {
                (Some(d), true) => format!("The clock was last checked over the internet on {d}. The call to prayer still plays."),
                (None, true) => "The clock is not being checked over the internet. The call to prayer still plays.".into(),
                (Some(d), false) => format!("The clock was last checked over the internet on {d}."),
                (None, false) => "The clock is not being checked over the internet.".into(),
            },
            Some("Check the internet connection. Without it the clock slowly becomes inaccurate."),
        ),
        ClockState::Untrusted => add(
            "clock",
            Level::Error,
            if f.announces {
                "The correct time is not known, so no call to prayer will be played."
            } else {
                "The correct time is not known."
            }
            .into(),
            Some("Connect PiDash to the internet; the clock then sets itself within a few minutes."),
        ),
    }

    for p in &f.report.causes {
        add(p.id, p.level, p.text.clone(), p.hint);
    }

    if due(f.output_down, OUTPUT_GRACE) {
        add(
            "audio-output",
            Level::Error,
            affects("PiDash cannot play any sound because the audio output is not available."),
            Some("Restart the Raspberry Pi if this does not go away within a few minutes."),
        );
    }
    // Without an answer from the output, nothing is known about the speaker either.
    if f.server_down.is_some() {
        if let Some(p) = f
            .server_problem
            .as_ref()
            .filter(|_| due(f.server_down, SPEAKER_GRACE))
        {
            add(p.id, p.level, affects(&p.text), p.hint);
        }
    } else if due(f.speaker_down, SPEAKER_GRACE) {
        let level = if soon.is_some() {
            Level::Error
        } else {
            Level::Warn
        };
        add(
            "speaker",
            level,
            affects("The Bluetooth speaker is not connected."),
            Some("Switch the speaker on and place it near the Raspberry Pi."),
        );
    }

    for p in &f.report.missed {
        add(p.id, p.level, p.text.clone(), p.hint);
    }

    match f.disk_free {
        Some(b) if b < DISK_ERROR => add(
            "disk",
            Level::Error,
            "The storage is full. PiDash can no longer save anything reliably.".into(),
            Some("Delete music you no longer need."),
        ),
        Some(b) if b < DISK_WARN => add(
            "disk",
            Level::Warn,
            format!(
                "Only {:.1} GB of storage is free, so no new music is downloaded.",
                b as f64 / 1e9
            ),
            Some("Delete music you no longer need."),
        ),
        _ => {}
    }

    let backup_text = match f.backup {
        Some(BackupState::Missing) => Some("There is no backup of the PiDash data yet.".into()),
        Some(BackupState::Age(a)) if a > BACKUP_MAX_AGE => Some(format!(
            "The last backup of the PiDash data is {} days old.",
            a.as_secs() / 86_400
        )),
        _ => None,
    };
    if let Some(text) = backup_text {
        let hint = "A backup is normally made every day. Check that there is enough free storage.";
        add("backup", Level::Warn, text, Some(hint));
    }

    out.extend(f.plugins.iter().cloned());
    out.sort_by_key(|p| p.level != Level::Error);
    out
}

/// Age of the newest file in the backup directory. Temporary files do not count, and neither does
/// the copy taken before a restore: it is not the daily backup.
fn newest_backup(dir: &Path, now: SystemTime) -> Option<Duration> {
    let counts = |name: &str| !name.ends_with(".tmp") && !backup::is_safety_copy(name);
    std::fs::read_dir(dir)
        .ok()?
        .filter_map(|e| e.ok())
        .filter(|e| counts(&e.file_name().to_string_lossy()))
        .filter_map(|e| e.metadata().ok())
        .filter(|m| m.is_file())
        .filter_map(|m| m.modified().ok())
        .max()
        .map(|t| now.duration_since(t).unwrap_or_default())
}

/// Since when a condition has lasted.
#[derive(Default)]
struct Since(Option<Instant>);

impl Since {
    fn update(&mut self, down: bool) -> Option<Duration> {
        if !down {
            self.0 = None;
            return None;
        }
        Some(self.0.get_or_insert_with(Instant::now).elapsed())
    }
}

/// (is the speaker missing?, can an announcement be heard?). A speaker that was never connected
/// is not missing: the displays or the device's own output play instead.
fn speaker_state(db: &db::Db, connected: Option<bool>) -> (bool, bool) {
    let known = setup::update(db, |s| s.speaker |= connected == Some(true)).speaker;
    (
        known && connected == Some(false),
        !known || connected == Some(true),
    )
}

/// The engine played it, but nobody heard it if the speaker was gone.
fn heard(mut r: Record, audible: bool) -> Record {
    if r.outcome == Outcome::Played && !audible {
        r.outcome = Outcome::Failed(Fault::Speaker);
    }
    r
}

/// Endless task: checks, evaluates and logs changes.
pub async fn run(state: Arc<AppState>) {
    let (mut server, mut speaker) = (Since::default(), Since::default());
    let started = Instant::now();
    let mut slow = (None, None);
    let mut round = 0u32;
    let mut tick = tokio::time::interval(EVERY);
    loop {
        tokio::select! {
            _ = tick.tick() => {
                if slow_due(round, &state.infra.problems.read()) {
                    slow = slow_facts(started.elapsed()).await;
                }
                round += 1;
            }
            _ = state.infra.audio_status.changed.notified() => {}
        }
        let connected = state.output.connected().await;
        let server_down = server.update(connected.is_none());
        let (missing, audible) = speaker_state(&state.db, connected);
        let speaker_down = speaker.update(missing);
        for r in state.infra.audio_status.take_records() {
            state.plugins.announced(&state, &heard(r, audible));
        }
        // Files and database: not on the Tokio workers.
        let st = state.clone();
        let list = tokio::task::spawn_blocking(move || {
            clock_trust::persist(&st.db);
            assess(&collect(&st, server_down, speaker_down, slow))
        })
        .await;
        match list {
            Ok(list) => publish(&state.infra.problems, list),
            Err(e) => tracing::error!(error = %e, "problem check aborted"),
        }
    }
}

/// Answer to "I hear nothing" ([`sound_check`]).
#[derive(Debug, PartialEq, Serialize)]
pub struct Sound {
    /// Speakers and displays currently receiving the sound.
    speakers: Vec<String>,
    /// Causes PiDash has found, most important first; their texts are under `start.causes`.
    /// Empty: the sound is going out.
    causes: Vec<&'static str>,
}

struct SoundFacts {
    /// Built with audio (not the case on development machines).
    built: bool,
    file: FileCheck,
    output_down: bool,
    /// Who receives the sound; `None` = the output does not answer.
    speakers: Option<Vec<String>>,
    /// Volume of the Bluetooth speaker, if there is one.
    volume: Option<(u8, bool)>,
}

#[derive(Clone, Copy, PartialEq)]
enum FileCheck {
    Fine,
    Missing,
    Damaged,
}

/// Why the sound `file` cannot be heard right now. Unlike [`assess`], without grace periods:
/// someone is standing there waiting.
pub async fn sound_check(state: &AppState, file: &str) -> Sound {
    let (speakers, level) = tokio::join!(state.output.listeners(), state.output.level());
    let status = &state.infra.audio_status;
    judge(SoundFacts {
        built: cfg!(feature = "audio"),
        file: if !sound_there(file) {
            FileCheck::Missing
        } else if status.broken_files().contains(&file) {
            FileCheck::Damaged
        } else {
            FileCheck::Fine
        },
        output_down: status.output_down_for().is_some(),
        speakers,
        volume: level.map(|l| (l.percent, l.muted)),
    })
}

fn judge(f: SoundFacts) -> Sound {
    let mut causes = Vec::new();
    match f.file {
        FileCheck::Fine => {}
        FileCheck::Missing => causes.push("file_missing"),
        FileCheck::Damaged => causes.push("file_damaged"),
    }
    if !f.built {
        causes.push("no_sound_build");
    } else if f.output_down {
        causes.push("no_output");
    }
    match (&f.speakers, f.volume) {
        (None, _) => causes.push("no_server"),
        (Some(l), _) if l.is_empty() => causes.push("no_speaker"),
        (_, Some((_, true))) => causes.push("muted"),
        (_, Some((0..=9, _))) => causes.push("quiet"),
        _ => {}
    }
    Sound {
        speakers: f.speakers.unwrap_or_default(),
        causes,
    }
}

/// An open warning is checked every round: whoever cleans up should see it disappear.
fn slow_due(round: u32, open: &[Problem]) -> bool {
    round.is_multiple_of(SLOW_EVERY) || open.iter().any(|p| matches!(p.id, "disk" | "backup"))
}

async fn slow_facts(up: Duration) -> (Option<u64>, Option<BackupState>) {
    let disk = storage::media_disk(&audio::media_dir()).await;
    let age =
        tokio::task::spawn_blocking(|| newest_backup(&backup::backup_dir(), SystemTime::now()))
            .await
            .ok()
            .flatten();
    let backup = match age {
        Some(a) => Some(BackupState::Age(a)),
        // The first backup only runs a few minutes after startup.
        None => (up > Duration::from_secs(1800)).then_some(BackupState::Missing),
    };
    (disk.map(|d| d.avail_bytes), backup)
}

fn collect(
    state: &AppState,
    server_down: Option<Duration>,
    speaker_down: Option<Duration>,
    (disk_free, backup): (Option<u64>, Option<BackupState>),
) -> Facts {
    let now = Utc::now();
    let tz = state.settings.read().tz();
    let at = |t: i64| -> Option<DateTime<_>> { tz.timestamp_opt(t, 0).single() };
    let status = &state.infra.audio_status;
    let clock = clock_trust::clock_state();
    // A hung engine plays as little as one without a device.
    let hung = state
        .infra
        .engine_beat
        .age()
        .filter(|a| *a > health::ENGINE_STALE);
    Facts {
        clock,
        announces: !state.plugins.sounds().is_empty(),
        last_synced: clock_trust::last_synced()
            .and_then(at)
            .map(|d| d.format("%-d %B %Y").to_string()),
        report: state.plugins.report(state, now),
        output_down: status.output_down_for().or(hung),
        server_down,
        server_problem: state.output.unreachable(),
        speaker_down,
        disk_free,
        // Without the correct time, any age is meaningless.
        backup: backup.filter(|_| clock.plays()),
        plugins: state.plugins.problems(state),
    }
}

fn publish(shared: &Shared, list: Vec<Problem>) {
    let mut cur = shared.write();
    for p in &list {
        if !cur.iter().any(|c| c.id == p.id && c.level == p.level) {
            tracing::warn!(id = p.id, level = ?p.level, "problem: {}", p.text);
        }
    }
    for c in cur.iter() {
        if !list.iter().any(|p| p.id == c.id) {
            tracing::info!(id = c.id, "problem resolved");
        }
    }
    *cur = list;
}

pub fn router() -> axum::Router<Arc<AppState>> {
    axum::Router::new().route("/api/v1/problems", axum::routing::get(api_problems))
}

/// Running checks and self-repair notices have the same shape.
#[derive(Serialize)]
#[serde(untagged)]
enum Shown {
    Check(Problem),
    Repair(crate::recovery::Notice),
}

async fn api_problems(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let checks = state.infra.problems.read().clone();
    let announces = !state.plugins.sounds().is_empty();
    crate::i18n::json(
        merged(checks, crate::recovery::notices(), announces),
        &["text", "hint"],
    )
}

/// `announces`: as for the clock, a repair names the prayer times only if there are any.
fn merged(
    checks: Vec<Problem>,
    repairs: Vec<crate::recovery::Notice>,
    announces: bool,
) -> Vec<Shown> {
    let repairs = repairs.into_iter().map(|n| match announces {
        true => n,
        false => n.plain(),
    });
    let checks = checks.into_iter().map(Shown::Check);
    checks.chain(repairs.map(Shown::Repair)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_797_768_000;

    #[test]
    fn repairs_are_listed_in_the_same_shape() {
        use crate::recovery::{Level, Notice};
        let n = Notice::new("db-restored", Level::Warn, "Repaired.", None);
        let js = serde_json::to_value(merged(assess(&fine()), vec![n], true)).unwrap();
        assert_eq!(js[0]["id"], "db-restored");
        assert_eq!(js[0]["level"], "warn");
        assert_eq!(js[0]["hint"], serde_json::Value::Null);
    }

    #[test]
    fn a_repair_names_the_prayer_times_only_if_there_are_any() {
        use crate::recovery::{Level, Notice};
        let hint = "Please check once that location and prayer times are right.";
        for announces in [true, false] {
            let n = Notice::new("settings-restored", Level::Warn, "Repaired.", Some(hint));
            let js = serde_json::to_value(merged(Vec::new(), vec![n], announces)).unwrap();
            let shown = js[0]["hint"].as_str().unwrap();
            assert_eq!(shown.contains("prayer"), announces, "{shown}");
        }
    }

    fn from_plugin((id, level): (&'static str, Level)) -> Problem {
        Problem {
            id,
            level,
            text: String::new(),
            hint: None,
        }
    }

    fn fine() -> Facts {
        Facts {
            clock: ClockState::Synced,
            announces: true,
            last_synced: Some("20 December 2026".into()),
            report: Report::default(),
            output_down: None,
            server_down: None,
            server_problem: Some(Problem {
                text: "The output does not answer.".into(),
                ..from_plugin(("snapserver", Level::Error))
            }),
            speaker_down: None,
            disk_free: Some(50 << 30),
            backup: Some(BackupState::Age(Duration::from_secs(86_400))),
            plugins: Vec::new(),
        }
    }

    fn secs(s: u64) -> Option<Duration> {
        Some(Duration::from_secs(s))
    }

    /// `(id, level)` of the assessment.
    fn ids(f: &Facts) -> Vec<(&'static str, Level)> {
        assess(f).iter().map(|p| (p.id, p.level)).collect()
    }

    #[test]
    fn only_a_previously_connected_speaker_is_missing() {
        let db = db::open_in_memory();
        assert_eq!(speaker_state(&db, Some(false)), (false, true));
        assert_eq!(speaker_state(&db, None), (false, true));
        assert_eq!(speaker_state(&db, Some(true)), (false, true));
        assert_eq!(speaker_state(&db, Some(false)), (true, false));
    }

    #[test]
    fn no_sound_names_only_detected_causes() {
        let base = || SoundFacts {
            built: true,
            file: FileCheck::Fine,
            output_down: false,
            speakers: Some(vec!["Kitchen".into()]),
            volume: Some((60, false)),
        };
        let check = |change: fn(&mut SoundFacts)| {
            let mut f = base();
            change(&mut f);
            judge(f).causes
        };
        assert!(check(|_| {}).is_empty());
        assert!(check(|f| f.volume = None).is_empty(), "only displays play");
        assert_eq!(check(|f| f.volume = Some((60, true))), ["muted"]);
        assert_eq!(check(|f| f.volume = Some((3, false))), ["quiet"]);
        assert_eq!(
            check(|f| (f.file, f.output_down) = (FileCheck::Missing, true)),
            ["file_missing", "no_output"]
        );
        assert_eq!(check(|f| f.speakers = Some(vec![])), ["no_speaker"]);
        assert_eq!(check(|f| f.speakers = None), ["no_server"]);
        assert_eq!(judge(base()).speakers, ["Kitchen"]);
    }

    #[test]
    fn all_fine_is_empty() {
        assert_eq!(assess(&fine()), []);
    }

    #[test]
    fn table_of_all_problems() {
        use Level::*;
        type Case = (
            &'static str,
            fn(&mut Facts),
            &'static [(&'static str, Level)],
        );
        let soon = |f: &mut Facts| f.report.unheard = Some("Asr will not be heard.".into());
        let cases: &[Case] = &[
            (
                "clock unchecked, plays",
                |f| f.clock = ClockState::Trusted,
                &[("clock", Warn)],
            ),
            (
                "clock unknown",
                |f| f.clock = ClockState::Untrusted,
                &[("clock", Error)],
            ),
            ("output just gone", |f| f.output_down = secs(5), &[]),
            (
                "output gone",
                |f| f.output_down = secs(30),
                &[("audio-output", Error)],
            ),
            ("snapserver just gone", |f| f.server_down = secs(60), &[]),
            (
                "snapserver gone",
                |f| f.server_down = secs(300),
                &[("snapserver", Error)],
            ),
            (
                "an output with nothing to say about it",
                |f| {
                    f.server_down = secs(300);
                    f.server_problem = None;
                },
                &[],
            ),
            (
                "speaker off",
                |f| f.speaker_down = secs(300),
                &[("speaker", Warn)],
            ),
            ("speaker briefly gone", |f| f.speaker_down = secs(299), &[]),
            (
                "space low",
                |f| f.disk_free = Some(1 << 30),
                &[("disk", Warn)],
            ),
            (
                "disk full",
                |f| f.disk_free = Some(1 << 20),
                &[("disk", Error)],
            ),
            ("space unknown", |f| f.disk_free = None, &[]),
            (
                "backup 4 days old",
                |f| f.backup = Some(BackupState::Age(Duration::from_secs(4 * 86_400))),
                &[("backup", Warn)],
            ),
            (
                "never a backup",
                |f| f.backup = Some(BackupState::Missing),
                &[("backup", Warn)],
            ),
            (
                "a plugin reports something",
                |f| {
                    f.plugins = [("x", Warn), ("y", Error)].map(from_plugin).into();
                },
                &[("y", Error), ("x", Warn)],
            ),
        ];
        for (name, change, want) in cases {
            let mut f = fine();
            change(&mut f);
            assert_eq!(ids(&f), *want, "{name}");
        }
        // Before an announcement there is no grace period, and the text names it.
        for (change, id) in [
            (
                (|f| f.output_down = secs(0)) as fn(&mut Facts),
                "audio-output",
            ),
            (|f| f.server_down = secs(0), "snapserver"),
            (|f| f.speaker_down = secs(0), "speaker"),
        ] {
            let mut f = fine();
            soon(&mut f);
            change(&mut f);
            let got = assess(&f);
            assert_eq!(ids(&f), [(id, Error)]);
            assert!(
                got[0].text.ends_with(". Asr will not be heard."),
                "{}",
                got[0].text
            );
        }
    }

    #[test]
    fn open_disk_warning_is_checked_every_round() {
        let mut f = fine();
        assert!(slow_due(0, &[]) && slow_due(10, &[]) && !slow_due(3, &assess(&f)));
        f.disk_free = Some(0);
        assert!(slow_due(3, &assess(&f)));
    }

    #[test]
    fn the_clock_warning_names_the_call_to_prayer_only_if_there_is_one() {
        for clock in [ClockState::Trusted, ClockState::Untrusted] {
            for last_synced in [None, Some("20 December 2026".to_string())] {
                for announces in [true, false] {
                    let last_synced = last_synced.clone();
                    let p = &assess(&Facts {
                        clock,
                        last_synced,
                        announces,
                        ..fine()
                    })[0];
                    assert_eq!(p.text.contains("call to prayer"), announces, "{}", p.text);
                    assert!(crate::i18n::find(&p.text).is_some(), "{}", p.text);
                }
            }
        }
    }

    /// On the wall the first one is the most visible.
    #[test]
    fn plugins_report_before_and_after_the_sound() {
        let problem = |id| Problem {
            id,
            level: Level::Error,
            text: "T".into(),
            hint: None,
        };
        let f = Facts {
            clock: ClockState::Untrusted,
            output_down: secs(30),
            server_down: secs(300),
            disk_free: Some(0),
            report: Report {
                unheard: None,
                causes: vec![problem("cause")],
                missed: vec![problem("missed")],
            },
            ..fine()
        };
        let ids: Vec<_> = assess(&f).iter().map(|p| p.id).collect();
        let want = [
            "clock",
            "cause",
            "audio-output",
            "snapserver",
            "missed",
            "disk",
        ];
        assert_eq!(ids, want);
    }

    #[test]
    fn played_without_a_speaker_is_not_heard() {
        let r = |outcome| Record {
            epoch: NOW,
            label: "Dhuhr".into(),
            outcome,
        };
        let failed = Outcome::Failed(Fault::Output);
        assert_eq!(heard(r(Outcome::Played), true), r(Outcome::Played));
        assert_eq!(
            heard(r(Outcome::Played), false),
            r(Outcome::Failed(Fault::Speaker))
        );
        assert_eq!(heard(r(failed), false), r(failed));
    }

    #[test]
    fn errors_come_before_warnings() {
        let mut f = fine();
        f.clock = ClockState::Trusted;
        f.disk_free = Some(0);
        assert_eq!(ids(&f), [("disk", Level::Error), ("clock", Level::Warn)]);
    }

    #[test]
    fn newest_backup_ignores_temporary_files() {
        let d = tempfile::tempdir().unwrap();
        let now = SystemTime::now();
        assert_eq!(newest_backup(d.path(), now), None);
        let put = |name: &str, days: u64| {
            let f = std::fs::File::create(d.path().join(name)).unwrap();
            f.set_modified(now - Duration::from_secs(days * 86_400))
                .unwrap();
        };
        put("broker-20261201.db", 9);
        put("broker-20261205.db", 5);
        put("broker-20261210.db.tmp", 0);
        assert_eq!(newest_backup(d.path(), now), secs(5 * 86_400));
    }

    #[test]
    fn newest_backup_ignores_the_copy_taken_before_a_restore() {
        let d = tempfile::tempdir().unwrap();
        let now = SystemTime::now();
        let put = |name: &str, days: u64| {
            let f = std::fs::File::create(d.path().join(name)).unwrap();
            f.set_modified(now - Duration::from_secs(days * 86_400))
                .unwrap();
        };
        put("before-restore-20261210-120000.pidash-backup", 0);
        assert_eq!(newest_backup(d.path(), now), None);
        put("broker-20261205.db", 5);
        assert_eq!(newest_backup(d.path(), now), secs(5 * 86_400));
    }

    #[tokio::test]
    async fn endpoint_returns_the_contract_shape() {
        use crate::test_support::{request, TestApp};
        use axum::http::{Method, StatusCode};
        let app = TestApp::new();
        let get = || request(&app.router, Method::GET, "/api/v1/problems", None);
        assert_eq!(get().await, (StatusCode::OK, serde_json::json!([])));
        *app.state.infra.problems.write() = vec![Problem {
            id: "disk",
            level: Level::Warn,
            text: "T".into(),
            hint: None,
        }];
        assert_eq!(
            get().await.1,
            serde_json::json!([{"id": "disk", "level": "warn", "text": "T", "hint": null}])
        );
    }
}
