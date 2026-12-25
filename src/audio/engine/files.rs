//! File mode: keep the sink filled from the user's queue and the playlist.

use std::time::Duration;

use super::{decode, shuffle_vec, Engine};
use crate::audio::queue::{next_in_queue, wants_preload};

impl Engine {
    /// Keeps the queue gapless (one track ahead). Broken files are skipped without blocking the
    /// loop.
    pub(super) fn tick_files(&mut self, mono: f64) {
        self.out.ambient.play(); // resume if paused before

        // Drop finished tracks BEFORE filling: preloading depends on the current track.
        while self.list.buffered.len() > self.out.ambient.len() {
            self.list.buffered.remove(0);
            // The next track was already buffered: wait at its beginning.
            if self.transport.stop_after && !self.out.ambient.empty() {
                self.transport.stop_after = false;
                self.transport.paused = true;
                self.out.ambient.pause();
                let _ = self.out.ambient.try_seek(Duration::ZERO);
            }
        }
        // "Stop after this track": pause once the sink is empty.
        if self.transport.stop_after && self.out.ambient.empty() {
            self.transport.stop_after = false;
            self.transport.paused = true;
        }
        // What someone picked plays at once, before the songs waiting in the user's queue.
        if !self.transport.paused && std::mem::take(&mut self.list.target_next) {
            self.load_next(mono);
        }
        self.fill_from_user_queue();
        self.fill_from_playlist(mono);
        // End of the list without repeat: stop; play starts over.
        if !self.transport.paused
            && self.out.ambient.empty()
            && !self.list.looping
            && !self.list.queue.is_empty()
            && self.list.qidx >= self.list.queue.len()
        {
            self.list.qidx = 0;
            self.transport.paused = true;
        }
        self.apply_resume();
        let mut n = self.sh.now_shared.write();
        n.paused = self.transport.paused;
        n.stalled = false;
        if let Some(track) = self.list.buffered.first() {
            n.source = track.source.clone();
            n.file = track.name().to_string();
        } else if !n.paused {
            // Nothing to play, e.g. no music file: then the old track is no longer playing either.
            n.source.clear();
            n.file.clear();
        }
        n.position_ms = self.out.ambient.get_pos().as_millis() as u64;
    }

    /// The user's queue comes first (entries that cannot be decoded are dropped).
    fn fill_from_user_queue(&mut self) {
        while !self.transport.paused
            && !self.list.user_queue.is_empty()
            && wants_preload(
                self.out.ambient.len(),
                self.list.buffered.first().and_then(|b| b.duration),
                self.out.ambient.get_pos(),
                self.transport.stop_after,
            )
        {
            let Some(path) = self.list.user_queue.pop_front() else {
                break;
            };
            if let Some(d) = decode(&path) {
                self.list.load(d, path, true, &self.out.ambient);
                self.out.ambient.play();
            } else {
                tracing::warn!(file = %path.display(), "Queue: cannot decode file, skipped");
            }
        }
    }

    /// Then the playlist.
    fn fill_from_playlist(&mut self, mono: f64) {
        let mut broken = 0usize;
        while !self.transport.paused
            && broken <= self.list.queue.len()
            && wants_preload(
                self.out.ambient.len(),
                self.list.buffered.first().and_then(|b| b.duration),
                self.out.ambient.get_pos(),
                self.transport.stop_after,
            )
        {
            match self.load_next(mono) {
                Some(true) => {}
                Some(false) => broken += 1,
                None => break,
            }
        }
    }

    /// Loads the next track of the playlist; `false` = it is broken, `None` = the list is over.
    fn load_next(&mut self, mono: f64) -> Option<bool> {
        // At the end of the list: with repeat start over (reshuffled if shuffle is on), otherwise
        // stop filling so that playback runs out.
        let path = next_in_queue(
            &mut self.list.queue,
            &mut self.list.qidx,
            self.list.looping,
            self.list.shuffle,
            shuffle_vec,
        )?;
        // Still in backoff: skip it without opening it again.
        if !self.list.broken.should_try(&path, mono) {
            return Some(false);
        }
        let Some(sound) = decode(&path) else {
            if self.list.broken.mark_failed(&path, mono) {
                tracing::warn!(file = %path.display(), "Ambient: file missing or not decodable, further attempts are not logged");
            }
            return Some(false);
        };
        self.list.broken.mark_ok(&path);
        self.list.load(sound, path, false, &self.out.ambient);
        self.out.ambient.play();
        Some(true)
    }

    /// Resume after a restart: once the target track is at the front of the sink, seek to the saved
    /// position. If the playlist plays another one instead, that position is of no use any more.
    fn apply_resume(&mut self) {
        let Some(first) = self.list.buffered.first() else {
            return;
        };
        if first.queued || self.list.pending_jump.is_some() {
            return;
        }
        if let Some((file, ms)) = self.list.resume.take() {
            if first.path.file_name() == file.file_name() {
                let _ = self.out.ambient.try_seek(Duration::from_millis(ms));
            }
        }
    }
}
