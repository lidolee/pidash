//! Commands to the engine, and the clonable handle that sends them.

use std::path::PathBuf;

#[cfg(test)]
use tokio::sync::mpsc::unbounded_channel;
use tokio::sync::mpsc::UnboundedSender;

/// Control commands. Regular ambient and adhan playback is driven by the engine itself, not from
/// here.
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub enum AudioCmd {
    Stop,
    /// Calibration click for measuring multiroom sync: plays the deterministic signal from
    /// [`calibration_signal`] once through the same `events` sink as the adhan, so snapserver
    /// delivers it sample-synchronously to ALL clients. Only used to measure latency (see
    /// `snapctl::set_latency`).
    Calibrate,
    /// Plays the test sound ([`super::chime`]) once.
    Chime,
    /// Pause (true) or resume (false) the ambient music.
    AmbientPause(bool),
    /// Pause until [`AudioCmd::AmbientRelease`]. Music that is paused anyway is not held.
    AmbientHold,
    /// Resume what [`AudioCmd::AmbientHold`] has paused, unless someone chose play, pause or stop
    /// since then.
    AmbientRelease,
    /// Skip to the next ambient track.
    AmbientSkip,
    /// Restart the current track. The engine only feeds forward, so "previous" means this.
    AmbientPrev,
    /// Stop playback (same as pause; the next play resumes).
    AmbientStop,
    /// Set repeat (true = loop the plan forever, false = stop at the end of the list).
    AmbientLoop(bool),
    /// Seek within the current ambient track (milliseconds). No effect on radio.
    AmbientSeek(u64),
    /// Play a track directly: jump to exactly this file of the active playlist, then continue the
    /// playlist (shuffle off: in plan order; on: this one first, the rest shuffled). Takes effect
    /// once the file is in the current plan (see [`decide_jump`]); no effect on radio.
    AmbientJump(PathBuf),
    /// "Up next" queue: insert the file before (`next`) or after the tracks already queued. The
    /// queue plays before the playlist.
    QueueAdd {
        file: PathBuf,
        next: bool,
    },
    /// Remove entry `index` from the queue, but only if `file` (the file name) is still there;
    /// otherwise remove the first entry with that name, since the list may have shifted between
    /// display and click.
    QueueRemove {
        index: usize,
        file: String,
    },
    /// Clear the queue.
    QueueClear,
    /// Resume after a restart: jump to `file` (like [`AudioCmd::AmbientJump`]), then seek to
    /// `position_ms`.
    AmbientResume {
        file: PathBuf,
        position_ms: u64,
    },
    /// Sleep timer "end of track": preload nothing more and pause after the current track.
    StopAfterCurrent(bool),
    /// Sleep timer: fade out over `secs` seconds, then pause.
    FadeOutPause(u32),
    /// Cancel a running fade-out (sleep timer turned off or set again).
    FadeCancel,
}

/// Maximum queue length, so the API cannot grow it without bound.
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub const USER_QUEUE_MAX: usize = 200;

#[derive(Clone)]
pub struct AudioHandle {
    pub(super) tx: UnboundedSender<AudioCmd>,
}

impl AudioHandle {
    pub fn stop(&self) {
        let _ = self.tx.send(AudioCmd::Stop);
    }
    /// Plays the calibration click once.
    pub fn calibrate(&self) {
        let _ = self.tx.send(AudioCmd::Calibrate);
    }
    /// Plays the test sound once.
    pub fn chime(&self) {
        let _ = self.tx.send(AudioCmd::Chime);
    }
    /// Pauses or resumes the ambient music.
    pub fn ambient_pause(&self, paused: bool) {
        let _ = self.tx.send(AudioCmd::AmbientPause(paused));
    }
    /// Pauses the ambient music until it is released.
    pub fn ambient_hold(&self) {
        let _ = self.tx.send(AudioCmd::AmbientHold);
    }
    /// Ends the hold; music paused for another reason stays paused.
    pub fn ambient_release(&self) {
        let _ = self.tx.send(AudioCmd::AmbientRelease);
    }
    /// Skips to the next ambient track.
    pub fn ambient_skip(&self) {
        let _ = self.tx.send(AudioCmd::AmbientSkip);
    }
    /// Restarts the current ambient track.
    pub fn ambient_prev(&self) {
        let _ = self.tx.send(AudioCmd::AmbientPrev);
    }
    /// Stops ambient playback (same as pause).
    pub fn ambient_stop(&self) {
        let _ = self.tx.send(AudioCmd::AmbientStop);
    }
    /// Sets repeat (true = forever, false = stop at the end).
    pub fn ambient_loop(&self, enabled: bool) {
        let _ = self.tx.send(AudioCmd::AmbientLoop(enabled));
    }
    /// Seeks to `ms` in the current ambient track.
    pub fn ambient_seek(&self, ms: u64) {
        let _ = self.tx.send(AudioCmd::AmbientSeek(ms));
    }
    /// Plays a track directly; `file` is a path from the ambient plan.
    pub fn ambient_jump(&self, file: PathBuf) {
        let _ = self.tx.send(AudioCmd::AmbientJump(file));
    }
    /// Queues a file (`next` = play it next).
    pub fn queue_add(&self, file: PathBuf, next: bool) {
        let _ = self.tx.send(AudioCmd::QueueAdd { file, next });
    }
    /// Removes a queue entry, checking its name (see [`AudioCmd::QueueRemove`]).
    pub fn queue_remove(&self, index: usize, file: String) {
        let _ = self.tx.send(AudioCmd::QueueRemove { index, file });
    }
    /// Clears the queue.
    pub fn queue_clear(&self) {
        let _ = self.tx.send(AudioCmd::QueueClear);
    }
    /// Turns "pause after the current track" on or off.
    pub fn stop_after_current(&self, on: bool) {
        let _ = self.tx.send(AudioCmd::StopAfterCurrent(on));
    }
    /// Fades out over `secs` seconds, then pauses.
    pub fn fade_out_pause(&self, secs: u32) {
        let _ = self.tx.send(AudioCmd::FadeOutPause(secs));
    }
    /// Cancels a running fade-out.
    pub fn fade_cancel(&self) {
        let _ = self.tx.send(AudioCmd::FadeCancel);
    }
}

/// Handle without an engine thread, for HTTP tests: commands end up in the returned receiver, so
/// tests can check what a handler would have sent. Does not depend on the "audio" feature.
#[cfg(test)]
pub(crate) fn detached_handle() -> (AudioHandle, tokio::sync::mpsc::UnboundedReceiver<AudioCmd>) {
    let (tx, rx) = unbounded_channel::<AudioCmd>();
    (AudioHandle { tx }, rx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jump_command_reaches_the_engine() {
        let (h, mut rx) = detached_handle();
        h.ambient_jump(PathBuf::from("/m/a.mp3"));
        match rx.try_recv() {
            Ok(AudioCmd::AmbientJump(p)) => assert_eq!(p, PathBuf::from("/m/a.mp3")),
            _ => panic!("expected AmbientJump"),
        }
    }
}
