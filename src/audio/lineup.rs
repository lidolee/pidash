//! Which announcement plays when. The plugins only say when a sound is due; how long it takes, only
//! the engine knows, so here is where two sounds that would overlap are put in order. The rule, as
//! `docs/architecture/audio.md` tells it to the user:
//!
//! - A call to prayer ([`is_call`]) starts on time and is never cut off. Only another call that is
//!   still playing holds it up: then it follows that one.
//! - What follows a call plays [`GAP`] seconds after it, or not at all if the next call is due
//!   before it would end.
//! - Every other sound gives way: if it would meet a call or what follows it, it plays afterwards.
//! - A test gives way to all of them and does not come back.

use crate::announce::{is_call, Announcement};

/// Silence between two sounds that follow each other directly, in seconds.
pub const GAP: f64 = 5.0;
/// The longest that this silence can be: starts are whole seconds.
pub const LONGEST_PAUSE: f64 = GAP + 1.0;

/// Which sound it is. The time alone does not tell: two can be due at the same moment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Id {
    /// When its announcement is due, even if it plays later.
    pub epoch: i64,
    pub file: &'static str,
    pub label: String,
}

impl Id {
    pub(super) fn of(a: &Announcement) -> Self {
        Self {
            epoch: a.epoch,
            file: a.file,
            label: a.label.clone(),
        }
    }
}

/// A sound with its place in time.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub id: Id,
    /// The announcement it belongs to: itself, or the one it follows. Stop ends both.
    pub leader: Id,
    pub start: i64,
    pub end: f64,
    /// Not a test.
    pub real: bool,
}

impl Entry {
    fn new(a: &Announcement, start: i64, secs: f64) -> Self {
        Self {
            id: Id::of(a),
            leader: Id::of(a),
            start,
            end: start as f64 + secs,
            real: true,
        }
    }

    /// A test plays at its time; [`scan`] ends it if something real comes.
    pub fn test(a: &Announcement, secs: f64) -> Self {
        Self {
            real: false,
            ..Self::new(a, a.epoch, secs)
        }
    }

    fn plays(&self, now: f64) -> bool {
        self.start as f64 <= now && now < self.end
    }
}

/// Start of a sound that directly follows one with this end.
fn after(end: f64) -> i64 {
    (end + GAP).round() as i64
}

/// Everything that is announced, in the order in which it plays, without overlaps. `secs`: duration
/// of a file; `playable`: a follower without a playable file is left out; `began`: when a sound that
/// has already begun did so ([`super::begun`]). A call among them stays where it is.
pub fn line_up(
    announced: &[Announcement],
    secs: impl Fn(&str) -> f64,
    playable: impl Fn(&str) -> bool,
    began: impl Fn(&Id) -> Option<i64>,
) -> Vec<Entry> {
    let (mut calls, others): (Vec<_>, Vec<_>) = announced.iter().partition(|a| is_call(&a.label));
    calls.sort_by_key(|a| a.epoch);
    let mut line: Vec<Entry> = Vec::new();
    for (i, call) in calls.iter().enumerate() {
        let start = if let Some(start) = began(&Id::of(call)) {
            // What new settings have put directly before it would cut it off.
            while line.last().is_some_and(|before| before.end >= start as f64) {
                line.pop();
            }
            start
        } else {
            match line.last() {
                Some(before) if call.epoch as f64 <= before.end => after(before.end),
                _ => call.epoch,
            }
        };
        let entry = Entry::new(call, start, secs(call.file));
        let next_call = calls.get(i + 1).map(|c| c.epoch as f64);
        let follower = call.then.filter(|f| playable(f.file)).map(|f| {
            let start = after(entry.end);
            Entry {
                id: Id {
                    epoch: call.epoch,
                    file: f.file,
                    label: f.label.to_string(),
                },
                start,
                end: start as f64 + secs(f.file),
                ..entry.clone()
            }
        });
        line.push(entry);
        line.extend(follower.filter(|f| next_call.is_none_or(|t| f.end < t)));
    }
    for other in others {
        give_way(&mut line, other, secs(other.file));
    }
    line
}

/// Puts `a` into the first place from its time on where it meets nothing.
fn give_way(line: &mut Vec<Entry>, a: &Announcement, secs: f64) {
    let mut start = a.epoch;
    for e in line.iter() {
        if start as f64 <= e.end && e.start as f64 <= start as f64 + secs {
            start = after(e.end);
        }
    }
    let at = line.partition_point(|e| e.start < start);
    line.insert(at, Entry::new(a, start, secs));
}

/// What the announcements mean for this moment.
#[derive(Clone, Debug, PartialEq)]
pub struct Scan {
    /// The sound that plays now.
    pub active: Option<Entry>,
    /// The sound that follows directly on the one that has just ended: until it starts there is
    /// silence.
    pub pause_before: Option<Entry>,
    /// Start of the next sound (`INFINITY` = none).
    pub next_start: f64,
    /// End of the last sound (`NEG_INFINITY` = none).
    pub last_end: f64,
}

impl Scan {
    /// The real announcement in progress. This is the one definition of it: from the first sound to
    /// the end of the last one that directly follows, with the pauses in between.
    pub fn in_progress(&self) -> Option<&Entry> {
        let active = self.active.as_ref().filter(|e| e.real);
        active.or(self.pause_before.as_ref())
    }
}

/// `line` is in order and without overlaps ([`line_up`]); without what was stopped by hand.
pub fn scan(line: &[&Entry], test: Option<&Entry>, now: f64) -> Scan {
    let active = line.iter().find(|e| e.plays(now)).copied();
    let last = line.iter().rfind(|e| e.end <= now).copied();
    let next = line.iter().find(|e| e.start as f64 > now).copied();
    let directly = |last: &Entry, next: &Entry| next.start as f64 - last.end <= LONGEST_PAUSE;
    let pause_before = match (active, last, next) {
        (None, Some(last), Some(next)) if directly(last, next) => Some(next),
        _ => None,
    };
    let test = test.filter(|_| active.is_none() && pause_before.is_none());
    let starts = next.into_iter().chain(test).map(|e| e.start as f64);
    let ends = last.into_iter().chain(test).map(|e| e.end);
    Scan {
        active: active.or(test.filter(|t| t.plays(now))).cloned(),
        pause_before: pause_before.cloned(),
        next_start: starts.filter(|t| *t > now).fold(f64::INFINITY, f64::min),
        last_end: ends.filter(|t| *t <= now).fold(f64::NEG_INFINITY, f64::max),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::announce::{Follower, FRIDAY_MORNING, SALAWAT};

    const ADHAN: f64 = 180.0;
    const SHORT: f64 = 60.0;

    fn call(epoch: i64, label: &str, salawat: bool) -> Announcement {
        Announcement {
            epoch,
            file: "adhan.mp3",
            label: label.into(),
            then: salawat.then_some(Follower {
                file: "salawat.mp3",
                label: SALAWAT,
            }),
        }
    }

    fn friday(epoch: i64) -> Announcement {
        Announcement {
            epoch,
            file: "friday_morning.mp3",
            label: FRIDAY_MORNING[0].into(),
            then: None,
        }
    }

    fn lined(announced: &[Announcement]) -> Vec<Entry> {
        let secs = |f: &str| if f == "adhan.mp3" { ADHAN } else { SHORT };
        line_up(announced, secs, |_| true, |_| None)
    }

    /// Label and start of everything that plays.
    fn starts(announced: &[Announcement]) -> Vec<(String, i64)> {
        let entries = lined(announced).into_iter();
        entries.map(|e| (e.id.label, e.start)).collect()
    }

    fn is(got: Vec<(String, i64)>, want: &[(&str, i64)]) {
        let got: Vec<_> = got.iter().map(|(l, t)| (l.as_str(), *t)).collect();
        assert_eq!(got, want);
    }

    #[test]
    fn a_follower_starts_after_the_gap_if_its_file_can_be_played() {
        let calls = [call(1000, "Dhuhr", true), call(5000, "Asr", false)];
        let want = [("Dhuhr", 1000), ("Salawat", 1185), ("Asr", 5000)];
        is(starts(&calls), &want);
        let line = lined(&calls);
        assert_eq!(line[1].leader, line[0].id);
        assert_eq!(line[1].end, 1245.0);
        let without = line_up(&calls, |_| ADHAN, |f| f != "salawat.mp3", |_| None);
        assert_eq!(without.len(), 2);
        // A duration with a fraction: the start is the nearest whole second.
        let odd = line_up(&calls, |_| 180.7, |_| true, |_| None);
        assert_eq!(odd[1].start, 1186);
    }

    /// The Friday sound never meets a call, wherever its time lies around it.
    #[test]
    fn the_friday_sound_waits_for_the_call_and_what_follows_it() {
        let fajr = call(1000, "Fajr", true); // until 1180, salawat 1185 to 1245
        for at in [941, 1000, 1060, 1179, 1182, 1244] {
            let want = [("Fajr", 1000), ("Salawat", 1185), ("Friday morning", 1250)];
            is(starts(&[fajr.clone(), friday(at)]), &want);
            is(starts(&[friday(at), fajr.clone()]), &want);
        }
        let before = [("Friday morning", 900), ("Fajr", 1000), ("Salawat", 1185)];
        is(starts(&[friday(900), fajr.clone()]), &before);
        // Behind the first call it would run into the second one.
        let (a, b) = (call(1000, "Fajr", false), call(1200, "Dhuhr", false));
        let want = [("Fajr", 1000), ("Dhuhr", 1200), ("Friday morning", 1385)];
        is(starts(&[a, friday(1100), b]), &want);
    }

    #[test]
    fn two_calls_are_both_heard_to_the_end() {
        let (a, b) = (call(1000, "Maghrib", true), call(1000, "Isha", true));
        let want = [("Maghrib", 1000), ("Isha", 1185), ("Salawat", 1370)];
        is(starts(&[a.clone(), b]), &want);
        // The next call is on time; there is no room left for what would follow the first.
        let b = call(1200, "Isha", false);
        is(starts(&[a, b]), &[("Maghrib", 1000), ("Isha", 1200)]);
    }

    fn at(line: &[Entry], test: Option<&Entry>, now: f64) -> Scan {
        scan(&line.iter().collect::<Vec<_>>(), test, now)
    }

    fn label(e: Option<&Entry>) -> Option<&str> {
        e.map(|e| e.id.label.as_str())
    }

    #[test]
    fn the_pause_belongs_to_the_announcement() {
        let line = lined(&[
            call(1000, "Fajr", true),
            friday(1000),
            call(9000, "Asr", true),
        ]);
        let progress = |now| {
            at(&line, None, now)
                .in_progress()
                .map(|e| e.id.label.clone())
        };
        for (now, want) in [
            (999.0, None),
            (1000.0, Some("Fajr")),
            (1179.9, Some("Fajr")),
            (1180.0, Some("Salawat")),
            (1184.9, Some("Salawat")),
            (1245.0, Some("Friday morning")),
            (1309.9, Some("Friday morning")),
            (1310.0, None),
        ] {
            assert_eq!(progress(now).as_deref(), want, "{now}");
        }
        let s = at(&line, None, 1182.0);
        assert_eq!((s.active, s.next_start, s.last_end), (None, 1185.0, 1180.0));
        // Without the call before it, nothing is in progress before the Friday sound.
        let s = at(&line[2..], None, 1248.0);
        assert_eq!((s.pause_before, s.next_start), (None, 1250.0));
    }

    #[test]
    fn a_test_plays_only_while_nothing_real_does() {
        let line = lined(&[call(1000, "Dhuhr", true)]);
        let test = Entry::test(&call(950, "fajr", false), ADHAN);
        let s = at(&line, Some(&test), 960.0);
        assert_eq!(label(s.active.as_ref()), Some("fajr"));
        assert_eq!((s.in_progress(), s.next_start), (None, 1000.0));
        for now in [1000.0, 1100.0, 1182.0] {
            let s = at(&line, Some(&test), now);
            assert!(s.active.is_none_or(|e| e.real), "{now}");
        }
        // Before and after it the music fades as around every sound.
        assert_eq!(at(&line, Some(&test), 945.0).next_start, 950.0);
        assert_eq!(at(&[], Some(&test), 1131.0).last_end, 1130.0);
    }
}
