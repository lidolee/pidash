//! Ambient while no announcement is active: level, jump, transport and pause.

use std::time::Duration;

use super::{shuffle_vec, Engine, DUCK};
use crate::audio::events::{ambient_gain, sleep_fade};
use crate::audio::lineup::Scan;
use crate::audio::queue::{decide_jump, jump_queue, name_of, plan_contains, JumpDecision};

impl Engine {
    /// No announcement: play ambient, faded around the next and the last one. The order matters:
    /// first the plan change, then jump and transport, then filling the sink.
    pub(super) fn play_ambient(&mut self, now: f64, mono: f64, master: f32, scan: &Scan) {
        self.set_ambient_level(now, mono, master, scan);
        self.apply_plan_change();
        self.apply_jump(mono);
        self.apply_transport();
        if self.transport.paused {
            self.tick_paused(mono);
        } else if self.stream.cur_stream.is_some() {
            self.tick_stream(mono);
        } else {
            self.tick_files(mono);
        }
    }

    /// Ambient level for this tick: fade around announcements times sleep timer.
    fn set_ambient_level(&mut self, now: f64, mono: f64, master: f32, scan: &Scan) {
        let (fade_mul, fade_done) = sleep_fade(self.transport.fade, mono);
        if fade_done {
            self.transport.fade = None;
            self.transport.paused = true;
        }
        let gain = ambient_gain(now, scan.next_start, scan.last_end, DUCK, master);
        self.out.ambient.set_volume(gain * fade_mul);
    }

    /// Applies a remembered jump as soon as its target is in the plan.
    fn apply_jump(&mut self, mono: f64) {
        // Check against plan_files only NOW, after the plan change (reset/append) has been applied.
        // The new queue starts at the target; the sink is cleared so that `tick_files` loads the
        // target first.
        if let Some((target, since)) = self.list.pending_jump.take() {
            match decide_jump(
                self.stream.cur_stream.is_some(),
                plan_contains(&self.list.plan_files, &target),
                mono - since,
            ) {
                JumpDecision::Apply => {
                    if let Some((q, i)) = jump_queue(
                        &self.list.plan_files,
                        &target,
                        self.list.shuffle,
                        shuffle_vec,
                    ) {
                        self.list.queue = q;
                        self.list.qidx = i;
                        self.list.target_next = true;
                        self.list.unload(&self.out.ambient);
                        // A simultaneous skip/previous/seek was meant for the old track.
                        self.transport.skip_req = false;
                        self.transport.prev_req = false;
                        self.transport.seek_req = None;
                        self.transport.stop_after = false;
                    }
                }
                JumpDecision::Wait => self.list.pending_jump = Some((target, since)),
                JumpDecision::Drop => {
                    self.list.resume = None;
                    tracing::info!(
                        file = %target.display(),
                        "Ambient: jump dropped (not in the plan, or radio)"
                    )
                }
            }
        }
    }

    /// Applies skip, previous and seek to the current track.
    fn apply_transport(&mut self) {
        // These work only in file mode; for radio the requests are just cleared. "Previous"
        // restarts the current track because the engine only feeds forward. try_seek can fail
        // depending on the format; ignore that.
        if self.stream.cur_stream.is_none() {
            if self.transport.skip_req {
                self.skip();
                // "Next" plays the next track even when paused.
                self.transport.set_paused(false);
                self.transport.stop_after = false;
            }
            if self.transport.prev_req {
                self.seek(0);
            }
            if let Some(ms) = self.transport.seek_req {
                self.seek(ms);
            }
        }
        self.transport.skip_req = false;
        self.transport.prev_req = false;
        self.transport.seek_req = None;
    }

    /// "Next": ends the current track, or passes over the one that was picked but is not loaded
    /// yet (after a restart in the paused state), so that the one after it plays.
    fn skip(&mut self) {
        if self.list.target().is_some() {
            self.list.qidx += 1;
            self.list.target_next = false;
            self.list.resume = None;
        } else {
            self.out.ambient.skip_one();
        }
    }

    /// Seeks in the current track. An empty sink would keep the order for whatever is loaded next;
    /// there it only means something for the song that is still to be resumed.
    fn seek(&mut self, ms: u64) {
        if !self.out.ambient.empty() {
            // Blocks for 0 to ~5 ms according to rodio.
            let _ = self.out.ambient.try_seek(Duration::from_millis(ms));
        } else if let Some((_, resume_at)) = &mut self.list.resume {
            *resume_at = ms;
        }
    }

    /// Ambient is paused: stop the sink and do not refill it.
    fn tick_paused(&mut self, mono: f64) {
        // Live TV stays live: drain and discard its audio.
        self.hold_stream(mono);
        self.hang_up();
        self.out.ambient.pause();
        let mut n = self.sh.now_shared.write();
        n.paused = true;
        n.stalled = false;
        n.gave_up = false;
        // Switched while paused (live TV was stopped): the old source is no longer the one shown.
        if !n.source.is_empty() && n.source != self.list.cur_source {
            n.source = self.list.cur_source.clone();
            n.file.clear();
        }
        // A song that waits for the first play (after a restart in the paused state) is named.
        if let Some(target) = self.list.target().filter(|_| self.list.buffered.is_empty()) {
            n.source = self.list.cur_source.clone();
            n.file = name_of(target).to_string();
        }
        // The position stays visible (also after a seek while paused).
        n.position_ms = if self.stream.cur_stream.is_some() {
            0
        } else {
            self.list.position_ms(&self.out.ambient)
        };
    }
}
