//! Ambient while no announcement is active: level, jump, transport and pause.

use std::time::Duration;

use super::{shuffle_vec, Engine, DUCK, GAP};
use crate::audio::events::{ambient_gain, in_gap, sleep_fade, EventScan};
use crate::audio::queue::{decide_jump, jump_queue, plan_contains, JumpDecision};

impl Engine {
    /// No announcement: clear the event sink and play ambient with ducking. The order matters:
    /// first the plan change, then jump and transport, then filling the sink.
    pub(super) fn play_ambient(&mut self, now: f64, mono: f64, master: f32, scan: &EventScan) {
        if self.event.cur_event_epoch != i64::MIN {
            self.out.events.clear();
            self.event.cur_event_epoch = i64::MIN;
        }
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
    fn set_ambient_level(&mut self, now: f64, mono: f64, master: f32, scan: &EventScan) {
        // Between an announcement and its follower there is real silence: do NOT fade ambient
        // in. The window is [follower_epoch - GAP, follower_epoch). An extra 2 s before it
        // absorbs the rounding of adhan_dur.round(); that part still lies within the adhan, where
        // ambient is already at 0, so it is inaudible and the silence has no gap.
        let silent_gap = in_gap(self.event.followers.iter().map(|f| f.epoch), now, GAP);
        // Sleep timer: fade out over its duration, then pause and restore the full level for the
        // next play.
        let (fade_mul, fade_done) = sleep_fade(self.transport.fade, mono);
        if fade_done {
            self.transport.fade = None;
            self.transport.paused = true;
        }
        self.out.ambient.set_volume(
            ambient_gain(
                now,
                silent_gap,
                scan.next_epoch,
                scan.ended_end,
                DUCK,
                master,
            ) * fade_mul,
        );
    }

    /// Applies a remembered jump as soon as its target is in the plan.
    fn apply_jump(&mut self, mono: f64) {
        // Check against plan_files only NOW, after the plan change (reset/append) has been applied.
        // The new queue starts at the target; the sink is cleared so that the fill below appends
        // the target first.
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
                        self.out.ambient.clear();
                        self.list.buf_files.clear();
                        // A simultaneous skip/previous/seek was meant for the old track.
                        self.transport.skip_req = false;
                        self.transport.prev_req = false;
                        self.transport.seek_req = None;
                        self.transport.stop_after = false;
                    }
                }
                JumpDecision::Wait => self.list.pending_jump = Some((target, since)),
                JumpDecision::Drop => {
                    self.list.resume_seek = None;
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
                self.out.ambient.skip_one();
                // "Next" plays the next track even when paused.
                self.transport.paused = false;
                self.transport.stop_after = false;
            }
            if self.transport.prev_req {
                let _ = self.out.ambient.try_seek(Duration::ZERO);
            }
            // Seeking blocks for 0 to ~5 ms according to rodio.
            if let Some(ms) = self.transport.seek_req {
                let _ = self.out.ambient.try_seek(Duration::from_millis(ms));
            }
        }
        self.transport.skip_req = false;
        self.transport.prev_req = false;
        self.transport.seek_req = None;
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
        // Switched while paused (live TV was stopped): the old source is no longer the one shown.
        if !n.source.is_empty() && n.source != self.list.cur_source {
            n.source = self.list.cur_source.clone();
            n.file.clear();
        }
        // The position stays visible (also after a seek while paused).
        n.position_ms = if self.stream.cur_stream.is_some() {
            0
        } else {
            self.out.ambient.get_pos().as_millis() as u64
        };
    }
}
