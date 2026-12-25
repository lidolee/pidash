//! Announcements that have begun. New settings move only what is still to come: a sound that has
//! begun keeps its time, plays to its end and is not announced again at the new one. Only a Friday
//! sound still gives way to a call that is moved into it ([`super::lineup`]). What was stopped by
//! hand stays silent, also after a restart ([`super::stopped`]).

use super::lineup::{Entry, Id, LONGEST_PAUSE};
use super::stopped::Stopped;
use crate::announce::{Announcement, Sound};
use crate::config::ADJ_MAX_MINUTES;

/// Two announcements with the same name are the same one if they are at most this far apart, in
/// seconds: the whole range in which a time can be corrected. The one of the next day is farther.
const SAME: i64 = 2 * ADJ_MAX_MINUTES * 60;

struct One {
    announcement: Announcement,
    /// When it began, which is later than it was due if it had to wait. Up to [`LONGEST_PAUSE`]
    /// ahead: the pause before it already belongs to it.
    start: i64,
    stopped: bool,
}

impl One {
    fn is(&self, a: &Announcement) -> bool {
        self.announcement.label == a.label && (self.announcement.epoch - a.epoch).abs() <= SAME
    }
}

#[derive(Default)]
pub struct Begun(Vec<One>);

impl Begun {
    /// At the start: only what was stopped by hand is still known. `sounds`: those of the plugins.
    pub fn after_restart(last: Option<Stopped>, sounds: &[Sound]) -> Self {
        let one = last.and_then(|s| {
            let sound = sounds.iter().find(|x| x.file == s.file)?;
            let announcement = Announcement {
                epoch: s.epoch,
                file: sound.file,
                label: s.label,
                // Stopped with it.
                then: None,
            };
            Some(One {
                announcement,
                start: s.start,
                stopped: true,
            })
        });
        Self(one.into_iter().collect())
    }

    /// What is announced according to the settings, except that everything that has begun stays as
    /// it was.
    pub fn keep(&mut self, mut announced: Vec<Announcement>, now: i64) -> Vec<Announcement> {
        // Begins later than that: the clock was set back, so it was not its time yet.
        let begun = |b: &One| b.start - now <= LONGEST_PAUSE as i64;
        let counts = |b: &One| begun(b) && now - b.announcement.epoch <= SAME;
        self.0.retain(counts);
        announced.retain(|a| !self.0.iter().any(|b| b.is(a)));
        announced.extend(self.0.iter().map(|b| b.announcement.clone()));
        announced
    }

    /// `leader` is in progress. `announced` and `line` are those it comes from.
    pub fn note(&mut self, leader: &Id, announced: &[Announcement], line: &[Entry]) {
        if self.find(leader).is_some() {
            return;
        }
        let announcement = announced.iter().find(|a| Id::of(a) == *leader);
        let entry = line.iter().find(|e| e.id == *leader);
        if let (Some(announcement), Some(entry)) = (announcement, entry) {
            self.0.push(One {
                announcement: announcement.clone(),
                start: entry.start,
                stopped: false,
            });
        }
    }

    /// Stopped by hand. Returns what has to be remembered over a restart.
    pub fn stop(&mut self, leader: &Id) -> Option<Stopped> {
        let mut all = self.0.iter_mut();
        let one = all.find(|b| Id::of(&b.announcement) == *leader)?;
        one.stopped = true;
        Some(Stopped {
            epoch: leader.epoch,
            file: leader.file.to_string(),
            label: leader.label.clone(),
            start: one.start,
        })
    }

    pub fn is_stopped(&self, leader: &Id) -> bool {
        self.find(leader).is_some_and(|b| b.stopped)
    }

    pub fn start_of(&self, id: &Id) -> Option<i64> {
        self.find(id).map(|b| b.start)
    }

    fn find(&self, id: &Id) -> Option<&One> {
        self.0.iter().find(|b| Id::of(&b.announcement) == *id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::announce::{Follower, FRIDAY_MORNING, SALAWAT};
    use crate::audio::lineup::line_up;

    const T: i64 = 1_800_000_000;
    const DAY: i64 = 86_400;

    fn call(epoch: i64, label: &str) -> Announcement {
        Announcement {
            epoch,
            file: "adhan.mp3",
            label: label.into(),
            then: Some(Follower {
                file: "salawat.mp3",
                label: SALAWAT,
            }),
        }
    }

    fn line(begun: &Begun, announced: &[Announcement]) -> Vec<Entry> {
        line_up(announced, |_| 180.0, |_| true, |id| begun.start_of(id))
    }

    /// Label and start of everything that plays, counted from `T`.
    fn times(line: &[Entry]) -> Vec<(&str, i64)> {
        line.iter().map(|e| (&*e.id.label, e.start - T)).collect()
    }

    /// `label` has begun at `T`.
    fn begun(label: &str) -> Begun {
        let mut b = Begun::default();
        let announced = [call(T, label)];
        let line = line(&b, &announced);
        b.note(&Id::of(&announced[0]), &announced, &line);
        b
    }

    #[test]
    fn new_settings_move_only_what_has_not_begun() {
        let mut b = begun("Maghrib");
        for moved in [-7200, -120, 0, 180, 7200] {
            let new = vec![
                call(T + moved, "Maghrib"),
                call(T + 9000, "Isha"),
                call(T + DAY + moved, "Maghrib"),
            ];
            let kept = b.keep(new, T + 60);
            let line = line(&b, &kept);
            let next = DAY + moved;
            let want = [
                ("Maghrib", 0),
                (SALAWAT, 185),
                ("Isha", 9000),
                (SALAWAT, 9185),
                ("Maghrib", next),
                (SALAWAT, next + 185),
            ];
            assert_eq!(times(&line), want, "{moved}");
        }
        // Switched off while it plays: it is heard to its end, and it is the last one.
        let kept = b.keep(Vec::new(), T + 60);
        assert_eq!(kept, [call(T, "Maghrib")]);
        // Long over: it still does not come back at a later time of the same day.
        let kept = b.keep(vec![call(T + 7200, "Maghrib")], T + 3600);
        assert_eq!(kept, [call(T, "Maghrib")]);
    }

    /// Neither a call that new settings put just before it nor one they put into it cuts it off.
    #[test]
    fn a_call_that_plays_is_not_moved_by_another_one() {
        let mut b = begun("Maghrib");
        let new = vec![call(T - 60, "Asr"), call(T + 90, "Isha")];
        let kept = b.keep(new, T + 100);
        let want = [("Maghrib", 0), ("Isha", 185), (SALAWAT, 370)];
        assert_eq!(times(&line(&b, &kept)), want);
    }

    /// The rule for sounds that are not a call: they give way, also when they have begun.
    #[test]
    fn a_friday_sound_that_plays_gives_way_to_a_call() {
        let mut b = begun(FRIDAY_MORNING[0]);
        let friday = Announcement {
            then: None,
            ..call(T, FRIDAY_MORNING[0])
        };
        b.0[0].announcement = friday.clone();
        let kept = b.keep(vec![call(T + 30, "Fajr"), friday], T + 10);
        let want = [("Fajr", 30), (SALAWAT, 215), (FRIDAY_MORNING[0], 400)];
        assert_eq!(times(&line(&b, &kept)), want);
    }

    /// Stopped in the pause before it, or the clock was corrected by a moment: still stopped.
    #[test]
    fn a_stop_just_before_the_start_holds() {
        let maghrib = call(T, "Maghrib");
        let mut b = begun("Maghrib");
        assert!(b.stop(&Id::of(&maghrib)).is_some());
        for before in [6, 1, 0] {
            b.keep(vec![maghrib.clone()], T - before);
            assert!(b.is_stopped(&Id::of(&maghrib)), "{before}");
        }
        b.keep(vec![maghrib.clone()], T - 7);
        assert!(!b.is_stopped(&Id::of(&maghrib)));
    }

    /// The clock ran ahead: at the right time the call has to be heard, stopped before or not.
    #[test]
    fn a_clock_that_is_set_back_forgets_what_was_too_early() {
        for stop in [false, true] {
            let mut b = begun("Maghrib");
            if stop {
                assert!(b.stop(&Id::of(&call(T, "Maghrib"))).is_some());
            }
            let kept = b.keep(vec![call(T + 180, "Maghrib")], T - 3600);
            assert_eq!(kept, [call(T + 180, "Maghrib")]);
            assert!(!b.is_stopped(&Id::of(&kept[0])));
        }
    }

    #[test]
    fn a_stop_outlives_a_restart_and_new_settings() {
        let maghrib = call(T, "Maghrib");
        let stopped = begun("Maghrib").stop(&Id::of(&maghrib));
        let sounds = [Sound {
            file: "adhan.mp3",
            substitute: None,
        }];
        for moved in [0, 180] {
            let mut b = Begun::after_restart(stopped.clone(), &sounds);
            let kept = b.keep(
                vec![call(T + moved, "Maghrib"), call(T + 9000, "Isha")],
                T + 60,
            );
            let line = line(&b, &kept);
            let heard = line.iter().filter(|e| !b.is_stopped(&e.leader)).cloned();
            let heard: Vec<_> = heard.collect();
            assert_eq!(times(&heard), [("Isha", 9000), (SALAWAT, 9185)], "{moved}");
        }
        // The next day it is a new one.
        let mut b = Begun::after_restart(stopped.clone(), &sounds);
        let tomorrow = call(T + DAY, "Maghrib");
        let kept = b.keep(vec![tomorrow.clone()], T + DAY);
        assert_eq!(kept.first(), Some(&tomorrow));
        assert!(!b.is_stopped(&Id::of(&tomorrow)));
        // Its plugin is gone.
        let mut b = Begun::after_restart(stopped, &[]);
        assert_eq!(b.keep(Vec::new(), T + 60), []);
    }
}
