//! Announcements, what follows them, and tests: compute, report and play events. Which one plays
//! when is decided in [`crate::audio::lineup`].

use std::time::Duration;

use super::radio_reader::drain_live;
use super::{file_name, Engine};
use crate::audio::events::{
    duck_signal, event_drifted, event_pauses_ambient, stream_stays_live, DuckSignal, DRIFT,
};
use crate::audio::health::Fault;
use crate::audio::lineup::{line_up, scan, Entry, Scan};
use crate::audio::radio::stream_file_label;

/// Interval between checks of the sound files (seconds).
const CHECK_EVERY: f64 = 30.0;
/// Interval between attempts to play a running event after all.
const RETRY_EVERY: f64 = 5.0;

impl Engine {
    /// Recomputes the events every 2 s.
    pub(super) fn refresh_events(&mut self, now: f64, mono: f64) {
        if mono - self.event.files.checked_at >= CHECK_EVERY {
            self.check_files(mono);
        }
        let measured = self.event.files.take_measured();
        // `abs`: if the clock jumps back on the first sync, recompute at once.
        if measured || (now - self.event.line_calc).abs() > 2.0 {
            let s = self.sh.settings.read().clone();
            let at = chrono::DateTime::from_timestamp(now as i64, 0).unwrap_or_default();
            let announced = self.sh.plugins.announcements(&s, at);
            self.event.announced = self.event.begun.keep(announced, at.timestamp());
            self.event.line = line_up(
                &self.event.announced,
                |f| self.event_secs(f),
                |f| self.event.files.is_good(f),
                |id| self.event.begun.start_of(id),
            );
            self.event.line_calc = now;
        }
    }

    /// How long an event with `file` lasts. The sound may run behind the clock: its end is still
    /// heard.
    fn event_secs(&self, file: &str) -> f64 {
        self.event.files.secs(file) + DRIFT
    }

    fn check_files(&mut self, mono: f64) {
        let (broken, damaged) = self.event.files.check(mono);
        if !damaged.is_empty() && damaged != self.sh.status.damaged_files() {
            tracing::warn!(files = ?damaged, "Custom sound files are damaged, playing the bundled ones");
        }
        self.sh.status.set_broken_files(broken, damaged);
    }

    /// Finds out what is to be heard now and reports it to the dashboard.
    pub(super) fn scan_events(&mut self, now: f64) -> Scan {
        // Include the test (immediate, not cached) so that it runs in sync with the browsers like a
        // real announcement.
        let test = self.sh.test_event.read().clone();
        let test = test.map(|t| Entry::test(&t, self.event_secs(t.file)));
        // Stopped by hand: this announcement and what follows it are over, the next one is not.
        let stopped = |e: &&Entry| self.event.begun.is_stopped(&e.leader);
        let line = self.event.line.iter();
        let live: Vec<&Entry> = line.filter(|e| !stopped(e)).collect();
        let scan = scan(&live, test.as_ref(), now);
        let current = scan.in_progress().map(|e| e.leader.clone());
        if current.is_some() && test.is_some() {
            // It gives way for good: after the call nobody expects the rest of it.
            *self.sh.test_event.write() = None;
        }
        if let Some(leader) = &current {
            let e = &mut self.event;
            e.begun.note(leader, &e.announced, &e.line);
        }
        self.event.current = current;
        self.publish_event(scan.active.as_ref(), scan.pause_before.as_ref());
        scan
    }

    /// Reports to the dashboard what plays, or what follows after the pause (writes only on change).
    fn publish_event(&self, active: Option<&Entry>, next: Option<&Entry>) {
        let label = |e: Option<&Entry>| e.map(|e| e.id.label.clone());
        let event = (label(active), active.is_some_and(|e| !e.real), label(next));
        let mut n = self.sh.now_shared.write();
        if (&n.event, n.event_test, &n.event_next) != (&event.0, event.1, &event.2) {
            (n.event, n.event_test, n.event_next) = event;
        }
    }

    /// Sends signals to the btduck task, which sets the speaker to 70 % and back. The heartbeat
    /// keeps the task's emergency restore from firing, since it does not know how long the
    /// announcement is. A test does not change the volume.
    pub(super) fn signal_ducking(&mut self, now: f64, in_progress: bool) {
        let signal = duck_signal(in_progress, self.event.duck_on, now, self.event.last_hb);
        let Some(signal) = signal else { return };
        self.event.duck_on = signal == DuckSignal::On;
        if self.event.duck_on {
            self.event.last_hb = now;
        }
        let _ = self.sh.duck_tx.send(self.event.duck_on);
    }

    /// Does an event pause the running ambient (or does the stream stay live)?
    pub(super) fn event_pauses_ambient(&self) -> bool {
        event_pauses_ambient(stream_stays_live(
            self.stream.cur_stream.is_some(),
            self.stream
                .radio_reader
                .as_ref()
                .is_some_and(|r| r.live.is_some() && r.vod),
        ))
    }

    /// An announcement is in progress or a test plays: the music is silent and waits, a live stream
    /// runs on unheard.
    pub(super) fn hold_ambient(&mut self, mono: f64) {
        self.out.ambient.set_volume(0.0);
        // Adopt a new source right away: it shows up at once and live TV gets drained. It is only
        // heard afterwards.
        self.apply_plan_change();
        let fed = self.sh.feed(self.stream.cur_stream.as_deref()).is_some();
        if self.sh.now_shared.read().source != self.list.cur_source {
            let file = match &self.stream.cur_stream {
                Some(_) => Some(stream_file_label(&self.list.cur_source, fed).to_string()),
                None => self.list.first_up().map(file_name),
            };
            let mut n = self.sh.now_shared.write();
            n.source.clear();
            // What was said of the old source does not hold for the new one.
            n.gave_up = false;
            // Without a music file nothing plays afterwards either.
            if let Some(file) = file {
                n.source.push_str(&self.list.cur_source);
                n.file = file;
            } else {
                n.file.clear();
            }
        }
        // PAUSE tracks instead of letting them run on muted, so they continue at the same position
        // afterwards. `play_ambient` resumes them unless the user paused. Live radio
        // deliberately runs on muted (its chunks are discarded below).
        if self.event_pauses_ambient() {
            self.out.ambient.pause();
            let mut n = self.sh.now_shared.write();
            n.paused = true;
            n.position_ms = self.list.position_ms(&self.out.ambient);
        }
        // Discard incoming radio chunks meanwhile so the station continues roughly live afterwards;
        // otherwise it would lag by the length of the announcement.
        if let Some(rr) = self
            .stream
            .radio_reader
            .as_mut()
            .filter(|r| r.live.is_none())
        {
            // Discarded chunks count as a sign of life for the watchdog. Live TV is drained below
            // at a controlled pace.
            while rr.rx.try_recv().is_ok() {
                self.stream.radio_sup.on_chunk(mono);
            }
        }
        // Live TV: take the channel if needed and report the anchor (the announcement has
        // priority). A live stream is drained silently in real time,
        // a regular video is held.
        drain_live(
            &mut self.stream.radio_reader,
            self.sh.feed(self.stream.cur_stream.as_deref()),
            &self.out.ambient,
            mono,
        );
        if fed {
            self.stream.radio_sup.hold(mono);
        }
    }

    /// Plays what is active at the synchronized position.
    pub(super) fn play_event(&mut self, ev: &Entry, now: f64, mono: f64, master: f32) {
        let off = (now - ev.start as f64).max(0.0);
        if self.event.loaded.as_ref() != Some(&ev.id) {
            self.start_event(ev, off, mono, master);
        } else if !self.out.events.empty() {
            self.out.events.set_volume(master);
            let pos = self.out.events.get_pos().as_secs_f64();
            if event_drifted(pos, off) {
                let _ = self.out.events.try_seek(Duration::from_secs_f64(off));
            }
        }
    }

    /// Nothing is active: whatever is left on the event sink ends.
    pub(super) fn end_event(&mut self) {
        if self.event.loaded.take().is_some() {
            self.out.events.clear();
        }
    }

    /// While the clock cannot be trusted no announcement starts, but one that plays is heard to its
    /// end. Then it is over for everyone who follows it.
    pub(super) fn finish_event_without_clock(&mut self, now: f64, mono: f64) {
        if !self.out.events.empty() {
            return;
        }
        self.end_event();
        self.event.current = None;
        self.publish_event(None, None);
        self.signal_ducking(now, false);
        self.watch_event(None, now, mono);
    }

    /// Puts the event's file (or the best substitute) on the event sink. If that fails, it stays
    /// silent and retries every [`RETRY_EVERY`].
    fn start_event(&mut self, ev: &Entry, off: f64, mono: f64, master: f32) {
        self.out.events.clear();
        self.event.loaded = None;
        if mono < self.event.retry_at {
            return;
        }
        let Some((file, d)) = self.event.files.open(ev.id.file) else {
            self.event.retry_at = mono + RETRY_EVERY;
            self.check_files(mono);
            tracing::error!(
                label = %ev.id.label, file = ev.id.file, dirs = ?self.event.files.dirs,
                "Announcement not playable (file missing or broken)"
            );
            return;
        };
        if file != ev.id.file {
            tracing::warn!(label = %ev.id.label, file = ev.id.file, substitute = file, "Sound file not playable, using a substitute");
            // So that the duration matches the substitute.
            self.check_files(mono);
        }
        self.out.events.append(d);
        let _ = self.out.events.try_seek(Duration::from_secs_f64(off));
        self.out.events.set_volume(master);
        self.out.events.play();
        self.event.loaded = Some(ev.id.clone());
    }

    /// Stop: ends the announcement in progress with everything that follows it, also in the pause
    /// before that.
    pub(super) fn stop_event(&mut self) {
        let leader = self.event.current.take();
        if let Some(stopped) = leader.and_then(|l| self.event.begun.stop(&l)) {
            self.sh.status.note_stopped(stopped);
        }
    }

    /// Records whether the running real announcement can actually be heard.
    pub(super) fn watch_event(&mut self, active: Option<&Entry>, now: f64, mono: f64) {
        let real = active.filter(|e| e.real);
        let fault = real.and_then(|ev| {
            let ended = self.out.events.empty();
            // The window is `DRIFT` longer than the sound, which may also be ahead of the clock.
            let too_early = ev.end - now > 2.0 * DRIFT;
            if self.sh.status.output_down_for().is_some() {
                Some(Fault::Output)
            } else if self.event.loaded.as_ref() != Some(&ev.id)
                // Empty too early = truncated file. Without a known duration the window is only an
                // estimate, and "empty" simply means the end.
                || (ended && too_early && self.event.files.known_secs(ev.id.file).is_some())
            {
                Some(Fault::File)
            } else {
                None
            }
        });
        let status = &self.sh.status;
        self.event.watch.observe(
            mono,
            real.map(|e| (e.id.epoch, e.id.label.as_str())),
            fault,
            |r| status.push(r),
        );
    }
}
