//! File mode: keep the sink filled from the user's queue and the playlist.

use std::time::Duration;

use rodio::Source;

use super::{decode, file_name, shuffle_vec, Engine};
use crate::audio::queue::{next_in_queue, wants_preload};

impl Engine {
    /// Keeps the queue gapless (one track ahead). Broken files are skipped without blocking the
    /// loop.
    pub(super) fn tick_files(&mut self, mono: f64) {
        self.out.ambient.play(); // resume if paused before

        // Drop finished tracks BEFORE filling: preloading depends on the current track.
        while self.list.buf_files.len() > self.out.ambient.len() {
            self.list.buf_files.pop_front();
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
        if let Some((src, file, _)) = self.list.buf_files.front() {
            n.source = src.clone();
            n.file = file.clone();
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
                self.list.buf_files.front().and_then(|b| b.2),
                self.out.ambient.get_pos(),
                self.transport.stop_after,
            )
        {
            let Some(path) = self.list.user_queue.pop_front() else {
                break;
            };
            if let Some(d) = decode(&path) {
                let name = file_name(&path);
                let dur = d.total_duration();
                self.out.ambient.append(self.list.leveled(d, &name));
                self.out.ambient.play();
                self.list
                    .buf_files
                    .push_back((self.list.cur_source.clone(), name, dur));
            } else {
                tracing::warn!(file = %path.display(), "Queue: cannot decode file, skipped");
            }
        }
    }

    /// Then the playlist.
    fn fill_from_playlist(&mut self, mono: f64) {
        if !self.list.queue.is_empty() && !self.transport.paused {
            let mut guard = 0usize;
            while guard <= self.list.queue.len()
                && wants_preload(
                    self.out.ambient.len(),
                    self.list.buf_files.front().and_then(|b| b.2),
                    self.out.ambient.get_pos(),
                    self.transport.stop_after,
                )
            {
                // At the end of the list: with repeat start over (reshuffled if shuffle is on),
                // otherwise stop filling so that playback runs out.
                let Some(path) = next_in_queue(
                    &mut self.list.queue,
                    &mut self.list.qidx,
                    self.list.looping,
                    self.list.shuffle,
                    shuffle_vec,
                ) else {
                    break;
                };
                // Broken file still in backoff: skip it without opening it again.
                if !self.list.broken.should_try(&path, mono) {
                    guard += 1;
                    continue;
                }
                match decode(&path) {
                    Some(d) => {
                        self.list.broken.mark_ok(&path);
                        let name = file_name(&path);
                        let dur = d.total_duration();
                        self.out.ambient.append(self.list.leveled(d, &name));
                        self.out.ambient.play();
                        self.list
                            .buf_files
                            .push_back((self.list.cur_source.clone(), name, dur));
                    }
                    None => {
                        if self.list.broken.mark_failed(&path, mono) {
                            tracing::warn!(file = %path.display(), "Ambient: file missing or not decodable, further attempts are not logged");
                        }
                        guard += 1;
                    }
                }
            }
        }
    }

    /// Resume after a restart: once the target track is at the front of the sink, seek to the saved
    /// position.
    fn apply_resume(&mut self) {
        if let Some((name, ms)) = self.list.resume_seek.as_ref() {
            if self.list.buf_files.front().map(|b| &b.1) == Some(name) {
                let _ = self.out.ambient.try_seek(Duration::from_millis(*ms));
                self.list.resume_seek = None;
            }
        }
    }
}
