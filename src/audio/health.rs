//! What the engine reports about its state (for `problems`): output device, unreadable sound
//! files, and whether an announcement was really played.

use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use tokio::sync::Notify;

use super::stopped::Stopped;

/// Why an announcement could not be heard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Fault {
    /// File missing or broken.
    File,
    /// No output device.
    Output,
    /// Speaker or snapserver not reachable.
    Speaker,
    /// PiDash was stopped in the meantime.
    Interrupted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// Running (stays like this after a crash in the middle).
    Started,
    Played,
    Failed(Fault),
}

/// Result of one announcement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub epoch: i64,
    pub label: String,
    pub outcome: Outcome,
}

#[derive(Default)]
struct Inner {
    output_down: Option<Instant>,
    broken_files: Vec<&'static str>,
    damaged_files: Vec<&'static str>,
    records: Vec<Record>,
    stopped: Option<Stopped>,
}

/// Shared between the engine (writes) and `problems` (reads).
#[derive(Default)]
pub struct AudioStatus {
    inner: Mutex<Inner>,
    /// New result, or the output device changed.
    pub changed: Notify,
    /// An announcement was stopped by hand.
    pub stop_noted: Notify,
}

impl AudioStatus {
    /// How long the output device has been missing (`None` = present, or a build without audio).
    pub fn output_down_for(&self) -> Option<Duration> {
        self.inner.lock().output_down.map(|t| t.elapsed())
    }

    /// Files that cannot be decoded, not even the bundled ones.
    pub fn broken_files(&self) -> Vec<&'static str> {
        self.inner.lock().broken_files.clone()
    }

    /// Damaged custom files for which the bundled one plays.
    pub fn damaged_files(&self) -> Vec<&'static str> {
        self.inner.lock().damaged_files.clone()
    }

    /// Takes the results reported since the last call.
    pub fn take_records(&self) -> Vec<Record> {
        std::mem::take(&mut self.inner.lock().records)
    }

    /// The announcement last stopped by hand, also before a restart.
    pub fn stopped(&self) -> Option<Stopped> {
        self.inner.lock().stopped.clone()
    }

    pub fn restore_stopped(&self, stopped: Stopped) {
        self.inner.lock().stopped = Some(stopped);
    }
}

#[cfg_attr(not(feature = "audio"), allow(dead_code))]
impl AudioStatus {
    pub fn set_output(&self, up: bool) {
        let mut i = self.inner.lock();
        if up {
            i.output_down = None;
        } else {
            i.output_down.get_or_insert_with(Instant::now);
        }
        self.changed.notify_one();
    }

    pub fn set_broken_files(&self, broken: Vec<&'static str>, damaged: Vec<&'static str>) {
        let mut i = self.inner.lock();
        i.broken_files = broken;
        i.damaged_files = damaged;
    }

    pub fn note_stopped(&self, stopped: Stopped) {
        self.inner.lock().stopped = Some(stopped);
        self.stop_noted.notify_one();
    }

    pub fn push(&self, r: Record) {
        self.inner.lock().records.push(r);
        self.changed.notify_one();
    }
}

/// After this much continuous silence at the start, the failure is reported during the event
/// instead of only at its end.
const REPORT_AFTER: f64 = 10.0;

struct Running {
    epoch: i64,
    label: String,
    heard: f64,
    silent: f64,
    fault: Option<Fault>,
    reported: bool,
    last: f64,
}

/// Measures for each announcement whether it was audible most of the time.
#[derive(Default)]
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub struct Watch(Option<Running>);

#[cfg_attr(not(feature = "audio"), allow(dead_code))]
impl Watch {
    /// One tick: the running real event (start, name) and what is currently keeping it from being
    /// heard.
    pub fn observe(
        &mut self,
        mono: f64,
        event: Option<(i64, &str)>,
        fault: Option<Fault>,
        mut emit: impl FnMut(Record),
    ) {
        // Two can be due at the same time, so the name counts too.
        if self.0.as_ref().map(|r| (r.epoch, r.label.as_str())) != event {
            if let Some(r) = self.0.take() {
                let outcome = match r.fault {
                    Some(f) if r.silent > r.heard => Outcome::Failed(f),
                    _ => Outcome::Played,
                };
                emit(Record {
                    epoch: r.epoch,
                    label: r.label,
                    outcome,
                });
            }
            if let Some((epoch, label)) = event {
                emit(Record {
                    epoch,
                    label: label.to_string(),
                    outcome: Outcome::Started,
                });
                self.0 = Some(Running {
                    epoch,
                    label: label.to_string(),
                    heard: 0.0,
                    silent: 0.0,
                    fault: None,
                    reported: false,
                    last: mono,
                });
            }
        }
        let Some(r) = self.0.as_mut() else { return };
        let dt = mono - r.last;
        r.last = mono;
        match fault {
            None => r.heard += dt,
            Some(f) => {
                r.silent += dt;
                r.fault = Some(f);
                if !r.reported && r.silent >= REPORT_AFTER && r.silent > r.heard {
                    r.reported = true;
                    emit(Record {
                        epoch: r.epoch,
                        label: r.label.clone(),
                        outcome: Outcome::Failed(f),
                    });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Outcome::*;

    /// Plays `(seconds, fault)` in 1 s ticks and returns the results.
    fn run(phases: &[(u32, Option<Fault>)]) -> Vec<Outcome> {
        let mut w = Watch::default();
        let mut out = Vec::new();
        let mut t = 0.0;
        w.observe(t, None, None, |r| out.push(r.outcome));
        for (secs, fault) in phases {
            for _ in 0..*secs {
                w.observe(t, Some((7, "Asr")), *fault, |r| {
                    assert_eq!((r.epoch, r.label.as_str()), (7, "Asr"));
                    out.push(r.outcome);
                });
                t += 1.0;
            }
        }
        w.observe(t, None, None, |r| out.push(r.outcome));
        out
    }

    #[test]
    fn played_failed_and_late_after_all() {
        let file = Some(Fault::File);
        let output = Some(Fault::Output);
        assert_eq!(run(&[(60, None)]), [Started, Played]);
        assert_eq!(
            run(&[(60, file)]),
            [Started, Failed(Fault::File), Failed(Fault::File)],
            "reported while still running"
        );
        assert_eq!(run(&[(3, output), (60, None)]), [Started, Played]);
        assert_eq!(
            run(&[(15, output), (60, None)]),
            [Started, Failed(Fault::Output), Played],
            "device came back in time"
        );
        assert_eq!(
            run(&[(5, None), (60, output)]).last(),
            Some(&Failed(Fault::Output)),
            "lost after 5 s"
        );
        assert_eq!(run(&[(1, None)]), [Started, Played], "started at the end");
    }

    #[test]
    fn two_events_due_at_the_same_time_are_two() {
        let mut w = Watch::default();
        let mut out = Vec::new();
        for (t, label) in [(0.0, "Fajr"), (9.0, "Fajr"), (9.1, "Friday morning")] {
            w.observe(t, Some((1, label)), None, |r| {
                out.push((r.label, r.outcome))
            });
        }
        let (fajr, friday) = ("Fajr".to_string(), "Friday morning".to_string());
        assert_eq!(
            out,
            [(fajr.clone(), Started), (fajr, Played), (friday, Started)]
        );
    }

    #[test]
    fn next_event_closes_the_previous_one() {
        let mut w = Watch::default();
        let mut out = Vec::new();
        for (t, ev) in [(0.0, (1, "Asr")), (9.0, (1, "Asr")), (9.1, (2, "Salawat"))] {
            w.observe(t, Some(ev), None, |r| out.push((r.epoch, r.outcome)));
        }
        assert_eq!(out, [(1, Started), (1, Played), (2, Started)]);
    }
}
