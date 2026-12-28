//! File mode: keep the sink filled from the user's queue and the playlist.

use std::time::Duration;

use super::{decode, shuffle_vec, Engine};
use crate::audio::queue::{next_in_queue, wants_preload};

/// A list of which not one file could be played is looked at again after this many seconds: a
/// look asks the file system about every file of the list.
const LIST_RETRY_SECS: f64 = 1.0;

impl Engine {
    /// Keeps the queue gapless (one track ahead). Broken files are skipped without blocking the
    /// loop.
    pub(super) fn tick_files(&mut self, mono: f64) {
        self.out.ambient.play(); // resume if paused before

        // Drop finished tracks BEFORE filling: preloading depends on the current track.
        let mut ended = false;
        while self.list.buffered.len() > self.out.ambient.len() {
            self.list.buffered.remove(0);
            ended = true;
            // The next track was already buffered: wait at its beginning.
            if self.transport.stop_after && !self.out.ambient.empty() {
                self.transport.stop_after = false;
                self.transport.paused = true;
                self.out.ambient.pause();
                let _ = self.out.ambient.try_seek(Duration::ZERO);
            }
        }
        // "Stop after this track": pause once it has ended and nothing follows in the sink. A sink
        // that was empty before (nothing loaded yet) has no track to wait for: play loads one.
        if self.transport.stop_after && ended && self.out.ambient.empty() {
            self.transport.stop_after = false;
            self.transport.paused = true;
        }
        // What someone picked plays at once, before the songs waiting in the user's queue.
        if !self.transport.paused && std::mem::take(&mut self.list.target_next) {
            self.load_next(mono);
        }
        self.fill_from_user_queue();
        if self.list.retry_at.is_none_or(|at| mono >= at) {
            let broken = self.fill_from_playlist(mono);
            self.end_of_list(broken);
            let wait = self.nothing_playable(broken);
            self.list.retry_at = wait.then_some(mono + LIST_RETRY_SECS);
        }
        self.apply_resume();
        let mut n = self.sh.now_shared.write();
        // Waiting for a list without a playable file is not playing, though nobody paused.
        let waiting = self.list.retry_at.is_some() && self.list.buffered.is_empty();
        n.paused = self.transport.paused || waiting;
        n.stalled = false;
        n.gave_up = false;
        if let Some(track) = self.list.buffered.first() {
            n.source = track.source.clone();
            n.file = track.name().to_string();
        } else if !self.transport.paused {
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

    /// Did the look that found `broken` files leave nothing to play: every file of the list
    /// failed and the sink is empty? E.g. the music folder is not there, or the first song of a new
    /// playlist is still on its way.
    fn nothing_playable(&self, broken: usize) -> bool {
        let list = &self.list;
        !self.transport.paused
            && self.out.ambient.empty()
            && !list.queue.is_empty()
            && broken >= list.queue.len()
    }

    /// End of the list without repeat: stop; play starts over. If not one of its files could be
    /// played (`broken` covers the whole list, e.g. a new playlist whose first song is still on its
    /// way), nothing has ended: it starts as soon as a file is there.
    fn end_of_list(&mut self, broken: usize) {
        let list = &mut self.list;
        if self.transport.paused
            || !self.out.ambient.empty()
            || list.looping
            || list.queue.is_empty()
            || list.qidx < list.queue.len()
        {
            return;
        }
        list.qidx = 0;
        self.transport.paused = broken < list.queue.len();
    }

    /// Then the playlist. Returns how many of its files could not be played this time.
    fn fill_from_playlist(&mut self, mono: f64) -> usize {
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
        broken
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
