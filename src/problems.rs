//! What is currently wrong, in words for laypeople (`GET /api/v1/problems`).
//!
//! A background task collects the state ([`Facts`]) every minute, and immediately on reports
//! from the engine, and [`assess`] evaluates it as a pure function. The endpoint only returns
//! the last result. Within [`LEAD`] before an announcement the grace periods do not apply, so
//! anything that would prevent it is visible in time. Why nothing can be heard at this moment is
//! another question: [`crate::sound_check`].

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use axum::extract::State;
use axum::Json;
use chrono::{DateTime, TimeZone, Utc};
use parking_lot::RwLock;
use serde::Serialize;

use crate::audio::{Fault, Outcome, Record};
use crate::clock_trust::{self, ClockState};
use crate::offline::{self, Offline};
use crate::{audio, backup, db, files, health, setup, storage, AppState};

/// Time between checks.
const EVERY: Duration = Duration::from_secs(60);
/// Period before an announcement without grace periods (one check more than 10 minutes, so the
/// warning is up by then at the latest).
pub const LEAD: i64 = 11 * 60;
/// Grace period for the output device (startup, PipeWire restart).
const OUTPUT_GRACE: Duration = Duration::from_secs(30);
/// Grace period for the output and its speakers (startup, Bluetooth reconnect).
const SPEAKER_GRACE: Duration = Duration::from_secs(5 * 60);
/// Grace period for the network (startup, restart of the router).
const NETWORK_GRACE: Duration = Duration::from_secs(5 * 60);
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
    /// The selected station or live TV failed for good and nothing took over.
    silent_source: Option<Problem>,
    /// How long there has been no network, and what is known about it.
    offline: Option<(Duration, Offline)>,
    /// Why the Wi-Fi from `wifi.txt` is not the network in use.
    unused_wifi: Option<String>,
    disk_free: Option<u64>,
    /// Is the data on a read-only file system?
    read_only: bool,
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

/// Evaluates the state (pure function). Errors first; within a level the order below stays.
fn assess(f: &Facts) -> Vec<Problem> {
    let mut out = Vec::new();
    out.extend(clock_problem(f));
    out.extend(f.report.causes.iter().cloned());
    out.extend(output_problem(f));
    out.extend(speaker_problem(f));
    out.extend(f.silent_source.clone());
    out.extend(f.report.missed.iter().cloned());
    out.extend(network_problem(f));
    out.extend(disk_problem(f));
    out.extend(backup_problem(f));
    out.extend(f.plugins.iter().cloned());
    out.sort_by_key(|p| p.level != Level::Error);
    out
}

fn clock_problem(f: &Facts) -> Option<Problem> {
    let (level, text, hint) = match f.clock {
        ClockState::Synced => return None,
        ClockState::Trusted => (
            Level::Warn,
            match (&f.last_synced, f.announces) {
                (Some(d), true) => format!("The clock was last checked over the internet on {d}. The call to prayer still plays."),
                (None, true) => "The clock is not being checked over the internet. The call to prayer still plays.".into(),
                (Some(d), false) => format!("The clock was last checked over the internet on {d}."),
                (None, false) => "The clock is not being checked over the internet.".into(),
            },
            "Check the internet connection. Without it the clock slowly becomes inaccurate.",
        ),
        ClockState::Untrusted => (
            Level::Error,
            if f.announces {
                "The correct time is not known, so no call to prayer will be played."
            } else {
                "The correct time is not known."
            }
            .into(),
            "Connect PiDash to the internet; the clock then sets itself within a few minutes.",
        ),
    };
    Some(Problem {
        id: "clock",
        level,
        text,
        hint: Some(hint),
    })
}

impl Facts {
    /// Grace period over, or an announcement coming up?
    fn due(&self, down: Option<Duration>, grace: Duration) -> bool {
        down.is_some_and(|d| d >= grace || self.report.unheard.is_some())
    }

    /// `text`, and which announcement would be missed next.
    fn affects(&self, text: &str) -> String {
        match &self.report.unheard {
            Some(unheard) => format!("{text} {unheard}"),
            None => text.to_string(),
        }
    }
}

fn output_problem(f: &Facts) -> Option<Problem> {
    f.due(f.output_down, OUTPUT_GRACE).then(|| Problem {
        id: "audio-output",
        level: Level::Error,
        text: f.affects("PiDash cannot play any sound because the audio output is not available."),
        hint: Some("Restart the Raspberry Pi if this does not go away within a few minutes."),
    })
}

fn speaker_problem(f: &Facts) -> Option<Problem> {
    // Without an answer from the output, nothing is known about the speaker either.
    if f.server_down.is_some() {
        let p = f.server_problem.as_ref()?;
        return f.due(f.server_down, SPEAKER_GRACE).then(|| Problem {
            text: f.affects(&p.text),
            ..p.clone()
        });
    }
    f.due(f.speaker_down, SPEAKER_GRACE).then(|| Problem {
        id: "speaker",
        level: match f.report.unheard {
            Some(_) => Level::Error,
            None => Level::Warn,
        },
        text: f.affects("The Bluetooth speaker is not connected."),
        hint: Some("Switch the speaker on and place it near the Raspberry Pi."),
    })
}

/// Without a network no phone reaches PiDash: only the wall display of the device itself can say so
/// (`network`). With one, the app says why it is not the Wi-Fi from `wifi.txt` (`wifi`).
fn network_problem(f: &Facts) -> Option<Problem> {
    const FILE: &str = "Check that your router is on, or use a network cable. For a new router or a new password, switch PiDash off, put its memory card or SSD into a computer and fill in wifi.txt again.";
    const AGAIN: &str = "To use the Wi-Fi, switch PiDash off, put its memory card or SSD into a computer and fill in wifi.txt again.";
    const CABLE: &str = "Check that your router is on, or connect PiDash to it with a cable.";
    let offline = f
        .offline
        .as_ref()
        .filter(|(since, _)| *since >= NETWORK_GRACE);
    let (id, text, hint) = match (offline, &f.unused_wifi) {
        (Some((_, offline)), _) => (
            "network",
            match offline.why() {
                Some(why) => format!("PiDash is not on your network. {why}"),
                None => "PiDash is not on your network.".into(),
            },
            if offline.wifi_file { FILE } else { CABLE },
        ),
        (None, Some(why)) => ("wifi", why.clone(), AGAIN),
        (None, None) => return None,
    };
    Some(Problem {
        id,
        level: Level::Warn,
        text,
        hint: Some(hint),
    })
}

fn disk_problem(f: &Facts) -> Option<Problem> {
    let (level, text, hint) = match f.disk_free {
        _ if f.read_only => (
            Level::Error,
            "The storage cannot be written to. PiDash can no longer save anything.".into(),
            "Restart the Raspberry Pi. If this comes back, the memory card is failing: replace it.",
        ),
        Some(b) if b < DISK_ERROR => (
            Level::Error,
            "The storage is full. PiDash can no longer save anything reliably.".into(),
            "Delete music you no longer need.",
        ),
        Some(b) if b < storage::MIN_FREE_BYTES => (
            Level::Warn,
            format!(
                "Only {:.1} GB of storage is free, so no new music is downloaded.",
                b as f64 / 1e9
            ),
            "Delete music you no longer need.",
        ),
        _ => return None,
    };
    Some(Problem {
        id: "disk",
        level,
        text,
        hint: Some(hint),
    })
}

fn backup_problem(f: &Facts) -> Option<Problem> {
    let text = match f.backup? {
        BackupState::Missing => "There is no backup of the PiDash data yet.".into(),
        BackupState::Age(a) if a > BACKUP_MAX_AGE => format!(
            "The last backup of the PiDash data is {} days old.",
            a.as_secs() / 86_400
        ),
        BackupState::Age(_) => return None,
    };
    Some(Problem {
        id: "backup",
        level: Level::Warn,
        text,
        hint: Some("A backup is normally made every day. Check that there is enough free storage."),
    })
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
    let (mut server, mut speaker, mut network) = <(Since, Since, Since)>::default();
    let mut watch = offline::Watch::default();
    let started = Instant::now();
    let mut slow = (None, false, None);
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
        let offline = watch.now();
        let offline = network.update(offline.is_some()).zip(offline);
        for r in state.infra.audio_status.take_records() {
            state.plugins.announced(&state, &heard(r, audible));
        }
        // Files and database: not on the Tokio workers.
        let st = state.clone();
        let list = tokio::task::spawn_blocking(move || {
            clock_trust::persist(&st.db);
            assess(&collect(&st, server_down, speaker_down, offline, slow))
        })
        .await;
        match list {
            Ok(list) => publish(&state.infra.problems, list),
            Err(e) => tracing::error!(error = %e, "problem check aborted"),
        }
    }
}

/// An open warning is checked every round: whoever cleans up should see it disappear.
fn slow_due(round: u32, open: &[Problem]) -> bool {
    round.is_multiple_of(SLOW_EVERY) || open.iter().any(|p| matches!(p.id, "disk" | "backup"))
}

async fn slow_facts(up: Duration) -> (Option<u64>, bool, Option<BackupState>) {
    let disk = storage::media_disk(&audio::media_dir()).await;
    let data = db::db_path();
    let read_only = storage::read_only(files::dir_of(&data)).await;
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
    (disk.map(|d| d.avail_bytes), read_only, backup)
}

fn collect(
    state: &AppState,
    server_down: Option<Duration>,
    speaker_down: Option<Duration>,
    offline: Option<(Duration, Offline)>,
    (disk_free, read_only, backup): (Option<u64>, bool, Option<BackupState>),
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
        silent_source: crate::playback::fallback::problem(state),
        offline,
        unused_wifi: offline::unused_wifi(),
        disk_free,
        read_only,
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
            silent_source: None,
            offline: None,
            unused_wifi: None,
            disk_free: Some(50 << 30),
            read_only: false,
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
                "the station failed for good and nothing took over",
                |f| f.silent_source = Some(from_plugin(("source", Warn))),
                &[("source", Warn)],
            ),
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
            (
                "memory card failed",
                |f| f.read_only = true,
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

    /// The family fills in `wifi.txt` for a new router and mistypes the password.
    #[test]
    fn a_lost_network_is_reported_with_the_reason() {
        let after = |secs, state| {
            let mut f = fine();
            f.offline = Some((Duration::from_secs(secs), Offline::of_helper(state)));
            assess(&f)
        };
        assert_eq!(
            after(299, Some("not_found\nHome\n")),
            [],
            "a router that restarts"
        );
        let p = &after(300, Some("wrong_password\nHome\n"))[0];
        assert_eq!((p.id, p.level), ("network", Level::Warn));
        assert_eq!(
            p.text,
            "PiDash is not on your network. The password for the Wi-Fi “Home” is wrong."
        );
        let found = crate::i18n::find(&p.text).unwrap();
        assert_eq!(found["code"], "no_network_why");
        assert_eq!(found["values"]["why"]["code"], "wifi.wrong_password");
        assert!(p.hint.unwrap().contains("wifi.txt"));

        let p = &after(300, None)[0];
        assert_eq!(p.text, "PiDash is not on your network.");
        assert!(
            !p.hint.unwrap().contains("wifi.txt"),
            "nothing reads it here"
        );

        let mut f = fine();
        f.unused_wifi = Offline::of_helper(Some("not_found\nHome\n")).why();
        assert_eq!(ids(&f), [("wifi", Level::Warn)]);
        let hint = assess(&f)[0].hint.unwrap();
        let has_one = !hint.contains("router") && !hint.contains("cable");
        assert!(has_one && hint.contains("wifi.txt"), "{hint}");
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
