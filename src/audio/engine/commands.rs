//! Commands from the channel. Most only set state that the rest of the iteration applies; test
//! playback and calibration act immediately.

use std::path::PathBuf;

use super::{file_name, Engine};
use crate::audio::calibration::calibration_signal;
use crate::audio::command::{AudioCmd, USER_QUEUE_MAX};
use crate::audio::queue::queue_remove_index;

impl Engine {
    /// Handles all pending commands (first the one that arrived while waiting), then ends test
    /// playback that has run out.
    pub(super) fn handle_commands(&mut self, mono: f64) {
        while let Some(cmd) = self.pending.take().or_else(|| self.sh.rx.try_recv().ok()) {
            match cmd {
                AudioCmd::Stop => {
                    self.stop_event();
                    self.out.events.clear();
                    self.event.test_playing = false;
                }
                AudioCmd::Calibrate => self.play_calibration(),
                // Pause and skip affect only ambient playback (applied in `play_ambient`); the
                // adhan is left alone.
                AudioCmd::AmbientPause(b) => self.transport.paused = b,
                AudioCmd::AmbientSkip => self.transport.skip_req = true,
                AudioCmd::AmbientPrev => self.transport.prev_req = true,
                // Stop behaves like pause: hold the sink, the next play resumes (see
                // `play_ambient`). A radio station is hung up meanwhile (`hang_up`).
                AudioCmd::AmbientStop => self.transport.paused = true,
                AudioCmd::AmbientLoop(b) => self.list.looping = b,
                AudioCmd::AmbientSeek(ms) => self.transport.seek_req = Some(ms),
                // Only remember it: `apply_jump` applies it after the plan change, because a reset
                // after the jump would discard it.
                AudioCmd::AmbientJump(file) => self.list.pending_jump = Some((file, mono)),
                AudioCmd::QueueAdd { file, next } => {
                    if self.list.user_queue.len() >= USER_QUEUE_MAX {
                        tracing::warn!("Queue full ({USER_QUEUE_MAX}), entry dropped");
                    } else if next {
                        self.list.user_queue.push_front(file);
                    } else {
                        self.list.user_queue.push_back(file);
                    }
                }
                AudioCmd::QueueRemove { index, file } => {
                    let q: Vec<PathBuf> = self.list.user_queue.iter().cloned().collect();
                    if let Some(i) = queue_remove_index(&q, index, &file) {
                        self.list.user_queue.remove(i);
                    }
                }
                AudioCmd::QueueClear => self.list.user_queue.clear(),
                AudioCmd::AmbientResume { file, position_ms } => {
                    self.list.resume_seek = Some((file_name(&file), position_ms));
                    self.list.pending_jump = Some((file, mono));
                }
                AudioCmd::StopAfterCurrent(b) => self.transport.stop_after = b,
                AudioCmd::FadeOutPause(secs) => self.transport.fade = Some((mono, f64::from(secs))),
                AudioCmd::FadeCancel => self.transport.fade = None,
            }
        }
        if self.event.test_playing && self.out.events.empty() {
            self.event.test_playing = false;
        }
    }

    /// Plays the calibration click on the event sink.
    fn play_calibration(&mut self) {
        // The level is fixed in the signal and NOT scaled by the master volume. The click takes the
        // same path through snapserver to all clients and ends by itself.
        self.out.events.clear();
        let buf = rodio::buffer::SamplesBuffer::new(1, 48_000, calibration_signal());
        self.out.events.append(buf);
        self.out.events.set_volume(1.0);
        // Mute ambient during the measurement: music mixed into the clicks would degrade the
        // cross-correlation. `play_ambient` restores the level once test_playing ends.
        self.out.ambient.set_volume(0.0);
        // Pause tracks instead of letting them run on muted (radio stays live); `play_ambient`
        // resumes them.
        if self.event_pauses_ambient() {
            self.out.ambient.pause();
        }
        self.out.events.play();
        self.event.test_playing = true;
        self.event.cur_event_epoch = i64::MIN;
    }
}
