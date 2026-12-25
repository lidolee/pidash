//! What is wrong with the call to prayer: no place, a sound file that cannot be played, and whether
//! the last one was heard.

use chrono::{DateTime, TimeZone, Utc};

use super::schedule::{audio_events_at, SOUNDS};
use crate::announce::{playable, sound_there, Announcement, FRIDAY_MORNING};
use crate::audio::{Fault, Outcome, Record};
use crate::problems::{Level, Problem, Report, LEAD};
use crate::{clock_trust, db, AppState};

/// How long a missed prayer stays listed at most.
const MISSED_FOR: i64 = 86_400;
/// This long after its start, a call without an end that does not play (any more) was interrupted.
const INTERRUPTED_AFTER: i64 = 15 * 60;

pub(super) const KV_LAST: &str = "adhan_last";

/// State of a file needed for the next prayers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FileState {
    /// Not playable, but there is a replacement.
    Replaced(&'static str),
    /// The user's own file is damaged; the supplied one plays.
    Supplied(&'static str),
    /// Not playable, and nothing would be heard.
    Silent(&'static str),
}

pub(super) fn report(state: &AppState, last: Option<Record>, now: DateTime<Utc>) -> Report {
    let t = now.timestamp();
    let s = state.settings.read().clone();
    let tz = s.tz();
    let hhmm = |t| {
        let at = tz.timestamp_opt(t, 0).single();
        at.map_or_else(String::new, |d| d.format("%H:%M").to_string())
    };
    let evs = audio_events_at(&s, now);
    let status = &state.infra.audio_status;
    let (broken, damaged) = (status.broken_files(), status.damaged_files());
    let ok = |f: &str| !broken.contains(&f) && sound_there(f);
    let soon = upcoming(&evs, t).filter(|_| clock_trust::clock_state().plays());
    let place = (!s.has_place()).then(no_place);
    let playing = {
        let np = state.now_playing.read();
        np.event.clone().filter(|_| !np.event_test)
    };
    let files = bad_files(&evs, t, ok, &damaged);
    Report {
        unheard: soon.map(|e| unheard(&e.label, &hhmm(e.epoch))),
        causes: place
            .into_iter()
            .chain(files.into_iter().map(file))
            .collect(),
        missed: last
            .and_then(|r| missed(&r, &hhmm(r.epoch), t, playing.as_deref()))
            .into_iter()
            .collect(),
    }
}

fn unheard(prayer: &str, time: &str) -> String {
    format!("The call to prayer for {prayer} at {time} will not be heard.")
}

fn no_place() -> Problem {
    Problem {
        id: "place",
        level: Level::Warn,
        text: "No town is set, so there are no prayer times and no call to prayer.".into(),
        hint: Some("Choose your town under Settings > Prayer Times."),
    }
}

/// The file name is only in the hint: wall displays show just the text.
fn file(bad: FileState) -> Problem {
    let (FileState::Silent(name) | FileState::Replaced(name) | FileState::Supplied(name)) = bad;
    let (id, what, hint) = file_purpose(name);
    let (level, text) = match bad {
        FileState::Silent(_) => (
            Level::Error,
            format!("{what} will not be heard: its sound is missing or damaged."),
        ),
        FileState::Supplied(_) => (
            Level::Warn,
            format!("{what} plays the sound that comes with PiDash, because your own file is damaged."),
        ),
        FileState::Replaced(_) => (
            Level::Warn,
            format!("{what}: its sound is missing or damaged. The normal call to prayer is played instead."),
        ),
    };
    Problem {
        id,
        level,
        text,
        hint: Some(hint),
    }
}

/// The last call to prayer, if it was not heard. `time`: its time of day; `playing`: what plays now
/// (the user's own file may be of any length).
fn missed(r: &Record, time: &str, now: i64, playing: Option<&str>) -> Option<Problem> {
    let fault = match r.outcome {
        Outcome::Failed(x) => x,
        Outcome::Started if playing == Some(&r.label) => return None,
        Outcome::Started if now - r.epoch > INTERRUPTED_AFTER => Fault::Interrupted,
        _ => return None,
    };
    if now - r.epoch >= MISSED_FOR {
        return None;
    }
    let why = match fault {
        Fault::File => "the sound file is missing or damaged",
        Fault::Output => "the audio output was not available",
        Fault::Speaker => "the speaker was not connected",
        Fault::Interrupted => "PiDash was interrupted",
    };
    Some(Problem {
        id: "adhan-missed",
        level: Level::Error,
        text: format!(
            "The last call to prayer ({}, {time}) was not played properly: {why}.",
            r.label
        ),
        hint: Some("This message disappears after the next call to prayer has been played."),
    })
}

/// ID per file (IDs are unique in the list), what fails without it, and what to do.
fn file_purpose(file: &str) -> (&'static str, &'static str, &'static str) {
    match file {
        "adhan_fajr.mp3" => (
            "adhan-file-fajr",
            "The call to prayer for Fajr",
            "Update PiDash under Settings > Update and backup. If this message stays, the sound file “adhan_fajr.mp3” must be copied to the device again.",
        ),
        "friday_morning.mp3" => (
            "adhan-file-friday",
            "The Friday morning recitation",
            "Update PiDash under Settings > Update and backup. If this message stays, the sound file “friday_morning.mp3” must be copied to the device again.",
        ),
        _ => (
            "adhan-file",
            "The call to prayer",
            "Update PiDash under Settings > Update and backup. If this message stays, the sound file “adhan.mp3” must be copied to the device again.",
        ),
    }
}

/// Does prayer audio start within [`LEAD`] (or right now)?
fn upcoming(evs: &[Announcement], now: i64) -> Option<&Announcement> {
    evs.iter().find(|e| (now..=now + LEAD).contains(&e.epoch))
}

/// Unplayable files among those needed for the next events.
fn bad_files(
    evs: &[Announcement],
    now: i64,
    ok: impl Fn(&str) -> bool,
    damaged: &[&str],
) -> Vec<FileState> {
    let mut seen = Vec::new();
    let mut out = Vec::new();
    for e in evs.iter().filter(|e| e.epoch >= now) {
        if seen.contains(&e.file) {
            continue;
        }
        seen.push(e.file);
        if !ok(e.file) {
            out.push(if playable(SOUNDS, e.file).any(&ok) {
                FileState::Replaced(e.file)
            } else {
                FileState::Silent(e.file)
            });
        } else if damaged.contains(&e.file) {
            out.push(FileState::Supplied(e.file));
        }
    }
    out
}

/// Label of the Friday morning sound in results stored by versions before 0.13.
const FORMER_FRIDAY_MORNING: &str = "Freitag früh";

/// The last result from before a restart.
pub(super) fn stored(db: &db::Db) -> Option<Record> {
    let mut r: Record = db::kv_get(db, KV_LAST).and_then(|js| serde_json::from_str(&js).ok())?;
    if r.label == FORMER_FRIDAY_MORNING {
        r.label = FRIDAY_MORNING[0].into();
    }
    Some(r)
}

/// Remembers the result of the last prayer and writes the event log.
/// Salawat does not count as the last prayer, as it would hide a missed adhan.
pub(super) fn record(db: &db::Db, last: &mut Option<Record>, r: Record) {
    let main = r.label != "Salawat";
    if main && last.as_ref() == Some(&r) {
        return; // a failure is reported during and at the end of the event
    }
    let done = match r.outcome {
        Outcome::Started => None,
        Outcome::Played => Some(("prayer audio played", "ok")),
        Outcome::Failed(_) => Some(("prayer audio not played", "failed")),
    };
    if let Some((action, result)) = done {
        db::log_event(
            db,
            "automatic",
            "audio",
            action,
            Some(&r.label),
            Some(result),
            "engine",
        );
    }
    if main {
        match serde_json::to_string(&r) {
            Ok(js) => db::kv_set(db, KV_LAST, &js),
            Err(e) => tracing::error!(error = %e, "cannot store prayer result"),
        }
        *last = Some(r);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_797_768_000;

    fn rec(epoch: i64, outcome: Outcome) -> Record {
        Record {
            epoch,
            label: "Dhuhr".into(),
            outcome,
        }
    }

    #[test]
    fn file_names_only_appear_in_the_hint() {
        for file in ["adhan.mp3", "adhan_fajr.mp3", "friday_morning.mp3"] {
            for bad in [
                FileState::Silent(file),
                FileState::Replaced(file),
                FileState::Supplied(file),
            ] {
                let p = super::file(bad);
                assert!(!p.text.contains("mp3"), "{}", p.text);
                assert!(p.hint.unwrap().contains(file), "{:?}", p.hint);
            }
        }
    }

    #[test]
    fn missed_prayer_until_the_next_one_or_for_a_day() {
        let with = |age: i64, outcome| missed(&rec(NOW - age, outcome), "12:30", NOW, None);
        let p = with(600, Outcome::Failed(Fault::Output)).unwrap();
        assert_eq!((p.id, p.level), ("adhan-missed", Level::Error));
        assert_eq!(
            p.text,
            "The last call to prayer (Dhuhr, 12:30) was not played properly: the audio output was not available."
        );
        assert!(with(MISSED_FOR, Outcome::Failed(Fault::File)).is_none());
        assert!(with(200, Outcome::Started).is_none(), "still playing");
        let long = INTERRUPTED_AFTER + 1;
        assert!(with(long, Outcome::Started).is_some(), "crashed");
    }

    #[tokio::test]
    async fn a_long_recitation_is_not_interrupted_while_it_plays() {
        let (state, _rx) = crate::test_support::test_state();
        let now = Utc::now();
        let mut friday = rec(now.timestamp() - INTERRUPTED_AFTER - 60, Outcome::Started);
        friday.label = FRIDAY_MORNING[0].into();
        let missed = || report(&state, Some(friday.clone()), now).missed.len();
        assert_eq!(missed(), 1, "nothing plays");
        state.now_playing.write().event = Some(friday.label.clone());
        assert_eq!(missed(), 0);
        state.now_playing.write().event = Some("Asr".into());
        assert_eq!(missed(), 1, "that is the next one");
    }

    fn ev(epoch: i64, file: &'static str) -> Announcement {
        Announcement {
            epoch,
            file,
            label: "x".into(),
            then: None,
        }
    }

    #[test]
    fn lead_time_before_a_prayer() {
        let evs = [ev(NOW - 5, "adhan.mp3"), ev(NOW + 600, "adhan.mp3")];
        assert_eq!(upcoming(&evs, NOW).unwrap().epoch, NOW + 600);
        assert!(upcoming(&evs, NOW - 3600).is_none());
        assert!(upcoming(&evs, NOW + 601).is_none());
    }

    #[test]
    fn files_only_for_upcoming_events_with_replacement_for_fajr() {
        let evs = [
            ev(NOW - 5, "friday_morning.mp3"),
            ev(NOW + 5, "adhan.mp3"),
            ev(NOW + 9, "adhan_fajr.mp3"),
            ev(NOW + 10, "adhan.mp3"),
        ];
        use FileState::*;
        assert_eq!(bad_files(&evs, NOW, |_| true, &[]), []);
        assert_eq!(
            bad_files(&evs, NOW, |f| f == "adhan.mp3", &[]),
            [Replaced("adhan_fajr.mp3")]
        );
        assert_eq!(
            bad_files(&evs, NOW, |f| f == "adhan_fajr.mp3", &[]),
            [Silent("adhan.mp3")],
            "the Fajr adhan never replaces the normal one"
        );
        assert_eq!(
            bad_files(&evs, NOW, |_| false, &["adhan.mp3"]),
            [Silent("adhan.mp3"), Silent("adhan_fajr.mp3")]
        );
        let damaged = ["adhan_fajr.mp3", "friday_morning.mp3"];
        assert_eq!(
            bad_files(&evs, NOW, |_| true, &damaged),
            [Supplied("adhan_fajr.mp3")]
        );
    }

    /// A device upgraded from 0.12 may have stored its last result under the label of that time.
    #[test]
    fn a_stored_result_with_the_former_friday_label_is_read() {
        let db = db::open_in_memory();
        let mut friday = rec(NOW, Outcome::Failed(Fault::File));
        friday.label = "Freitag früh".into();
        db::kv_set(&db, KV_LAST, &serde_json::to_string(&friday).unwrap());
        friday.label = "Friday morning".into();
        assert_eq!(stored(&db), Some(friday.clone()));
        let text = missed(&friday, "06:00", NOW, None).unwrap().text;
        assert!(text.contains("(Friday morning, 06:00)"), "{text}");
    }

    #[test]
    fn result_is_remembered_and_logged_once() {
        let db = db::open_in_memory();
        let mut last = None;
        let failed = rec(NOW, Outcome::Failed(Fault::File));
        record(&db, &mut last, rec(NOW, Outcome::Started));
        record(&db, &mut last, failed.clone());
        record(&db, &mut last, failed.clone());
        let mut salawat = rec(NOW + 200, Outcome::Played);
        salawat.label = "Salawat".into();
        record(&db, &mut last, salawat);
        let stored: Record = serde_json::from_str(&db::kv_get(&db, KV_LAST).unwrap()).unwrap();
        assert_eq!(stored, failed, "Salawat does not hide the failure");
        let count = |action: &str| -> i64 {
            db.lock()
                .query_row(
                    "SELECT count(*) FROM events WHERE action=?1",
                    [action],
                    |r| r.get(0),
                )
                .unwrap()
        };
        assert_eq!(count("prayer audio not played"), 1);
        assert_eq!(count("prayer audio played"), 1);
    }

    #[test]
    fn the_sentence_for_sound_problems_has_a_translation() {
        let text = unheard("Asr", "15:02");
        assert_eq!(
            text,
            "The call to prayer for Asr at 15:02 will not be heard."
        );
        let whole = format!("The Bluetooth speaker is not connected. {text}");
        assert_eq!(crate::i18n::find(&whole).unwrap()["code"], "speaker_soon");
    }

    #[test]
    fn levels_of_the_causes() {
        let level = |bad| {
            let p = file(bad);
            (p.id, p.level)
        };
        use FileState::*;
        assert_eq!(level(Silent("adhan.mp3")), ("adhan-file", Level::Error));
        let fajr = level(Replaced("adhan_fajr.mp3"));
        assert_eq!(fajr, ("adhan-file-fajr", Level::Warn));
        assert_eq!((no_place().id, no_place().level), ("place", Level::Warn));
    }
}
