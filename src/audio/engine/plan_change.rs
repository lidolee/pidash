//! Adopts a changed ambient plan. The plan stays read-locked throughout, so the helpers work on
//! parts of the state instead of the whole engine.

use std::path::{Path, PathBuf};

use rodio::Sink;

use super::{decode, shuffle_vec, Engine, Playlist, StreamState};
use crate::audio::queue::{
    classify_plan_change, name_of, requeue_plan, reshuffle_queue, PlanChange, Progress, SinkAction,
};
use crate::audio::radio::RadioSupervisor;
use crate::audio::state::AmbientPlan;

impl Engine {
    /// Detects plan changes. First the radio state (on / off / other station), then append, no-op
    /// or reset in file mode: appending tracks lets the current one play on, only a real change
    /// rebuilds.
    pub(super) fn apply_plan_change(&mut self) {
        let p = self.sh.plan.read();
        if p.version != self.list.plan_ver {
            self.list.plan_ver = p.version;
            // Another list, or a file more: look at once.
            self.list.retry_at = None;
            self.list.gains = p.gains.clone();
            self.list.normalize = p.normalize;
            // "Stop after this track" was meant for the old source.
            if p.source != self.list.cur_source {
                self.transport.stop_after = false;
            }
            if p.stream != self.stream.cur_stream {
                switch_stream(&p, &mut self.stream, &mut self.list, &self.out.ambient);
            } else if self.stream.cur_stream.is_none() {
                self.list.apply_files(&p, &self.out.ambient);
            }
            // Same radio stream: keep streaming.
        }
    }
}

/// The radio state changes: stop the old ffmpeg reader (dropping it kills it), clear the sink and
/// the file queue.
fn switch_stream(p: &AmbientPlan, stream: &mut StreamState, list: &mut Playlist, ambient: &Sink) {
    stream.radio_reader = None;
    stream.radio_sup = RadioSupervisor::new();
    stream.levels.restart();
    list.unload(ambient);
    // What waited in the user's queue belonged to the old source.
    list.user_queue.clear();
    list.resume = None;
    list.queue.clear();
    list.plan_files.clear();
    list.qidx = 0;
    list.target_next = false;
    stream.cur_stream = p.stream.clone();
    list.cur_source = p.source.clone();
    list.shuffle = p.shuffle;
    // Radio on: the RadioSupervisor starts the ffmpeg reader right away in the radio branch.
    if stream.cur_stream.is_none() {
        // Back to file mode: rebuild the queue.
        list.queue = p.files.clone();
        list.plan_files = p.files.clone();
        if list.shuffle {
            shuffle_vec(&mut list.queue);
        }
    }
}

impl Playlist {
    /// Adopts a new file list in file mode.
    fn apply_files(&mut self, p: &AmbientPlan, ambient: &Sink) {
        match classify_plan_change(
            &self.cur_source,
            self.shuffle,
            &self.plan_files,
            &p.source,
            p.shuffle,
            &p.files,
        ) {
            PlanChange::None => {}
            PlanChange::Append(tail) => {
                self.queue.extend(tail);
                self.plan_files = p.files.clone();
            }
            PlanChange::Reshuffle => {
                // The current track plays on: the sink stays, only the order after it
                // changes.
                self.shuffle = p.shuffle;
                let (q, i) = reshuffle_queue(&p.files, self.progress(), p.shuffle, shuffle_vec);
                self.adopt(q, i, &p.files);
            }
            PlanChange::Requeue => self.requeue(p, ambient),
            PlanChange::Reset => {
                // Another source: the song to resume belonged to the old one. The first plan after
                // the start is the one it belongs to.
                if !self.cur_source.is_empty() {
                    self.resume = None;
                }
                let same_source = self.cur_source == p.source;
                self.queue = p.files.clone();
                self.plan_files = p.files.clone();
                self.shuffle = p.shuffle;
                self.cur_source = p.source.clone();
                self.qidx = 0;
                self.target_next = false;
                if self.shuffle {
                    shuffle_vec(&mut self.queue);
                }
                self.unload(ambient);
                // What waited in the user's queue belonged to the old source.
                if !same_source {
                    self.user_queue.clear();
                }
            }
        }
    }

    /// The track that was picked but is not loaded yet (`queue[qidx]`).
    pub(super) fn target(&self) -> Option<&Path> {
        let next = self.queue.get(self.qidx).filter(|_| self.target_next);
        next.map(PathBuf::as_path)
    }

    /// Takes over a rebuilt queue. A picked track stays picked only if it is still the next one.
    fn adopt(&mut self, queue: Vec<PathBuf>, qidx: usize, files: &[PathBuf]) {
        let target = self.target().map(Path::to_path_buf);
        self.target_next = target.is_some()
            && queue.get(qidx).map(|p| name_of(p)) == target.as_deref().map(name_of);
        self.queue = queue;
        self.qidx = qidx;
        self.plan_files = files.to_vec();
    }

    fn progress(&self) -> Progress<'_> {
        Progress {
            queue: &self.queue,
            qidx: self.qidx,
            buffered: &self.buffered,
            target: self.target(),
        }
    }

    /// Tracks removed or reordered: the current track plays on.
    fn requeue(&mut self, p: &AmbientPlan, ambient: &Sink) {
        let (q, i, action) = requeue_plan(&p.files, self.progress(), self.shuffle);
        self.adopt(q, i, &p.files);
        match action {
            SinkAction::Keep => {}
            SinkAction::Advance => self.unload(ambient),
            SinkAction::ResumeCurrent => {
                // Remember the position, clear the sink, append the current track again and seek to
                // that position.
                let pos = ambient.get_pos();
                let current = self.buffered[0].clone();
                self.unload(ambient);
                if let Some(d) = decode(&current.path) {
                    self.load(d, current.path, current.queued, ambient);
                    let _ = ambient.try_seek(pos);
                }
            }
        }
    }
}
