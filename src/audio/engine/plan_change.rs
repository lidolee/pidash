//! Adopts a changed ambient plan. The plan stays read-locked throughout, so the helpers work on
//! parts of the state instead of the whole engine.

use rodio::{Sink, Source};

use super::{decode, shuffle_vec, Engine, Playlist, StreamState};
use crate::audio::queue::{
    classify_plan_change, requeue_plan, reshuffle_queue, PlanChange, SinkAction,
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
    ambient.clear();
    list.buf_files.clear();
    list.queue.clear();
    list.plan_files.clear();
    list.qidx = 0;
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
                // The current track plays on: the sink and buf_files stay, only the order after
                // them changes.
                self.shuffle = p.shuffle;
                let buffered: Vec<String> =
                    self.buf_files.iter().map(|(_, f, _)| f.clone()).collect();
                let (q, i) = reshuffle_queue(&p.files, &buffered, self.shuffle, shuffle_vec);
                self.queue = q;
                self.qidx = i;
                self.plan_files = p.files.clone();
            }
            PlanChange::Requeue => self.requeue(p, ambient),
            PlanChange::Reset => {
                self.queue = p.files.clone();
                self.plan_files = p.files.clone();
                self.shuffle = p.shuffle;
                self.cur_source = p.source.clone();
                self.qidx = 0;
                if self.shuffle {
                    shuffle_vec(&mut self.queue);
                }
                ambient.clear();
                self.buf_files.clear();
            }
        }
    }

    /// Tracks removed or reordered: the current track plays on.
    fn requeue(&mut self, p: &AmbientPlan, ambient: &Sink) {
        let buffered: Vec<String> = self.buf_files.iter().map(|(_, f, _)| f.clone()).collect();
        let (q, i, action) = requeue_plan(&p.files, &self.queue, &buffered, self.shuffle);
        self.queue = q;
        self.qidx = i;
        self.plan_files = p.files.clone();
        match action {
            SinkAction::Keep => {}
            SinkAction::Advance => {
                ambient.clear();
                self.buf_files.clear();
            }
            SinkAction::ResumeCurrent => {
                // Remember the position, clear the sink, append the current track again and seek to
                // that position.
                let pos = ambient.get_pos();
                let cur = buffered[0].clone();
                ambient.clear();
                self.buf_files.clear();
                let path = p
                    .files
                    .iter()
                    .find(|f| f.file_name().and_then(|s| s.to_str()) == Some(cur.as_str()))
                    .cloned();
                if let Some(d) = path.as_ref().and_then(decode) {
                    let dur = d.total_duration();
                    ambient.append(self.leveled(d, &cur));
                    let _ = ambient.try_seek(pos);
                    self.buf_files
                        .push_back((self.cur_source.clone(), cur, dur));
                }
            }
        }
    }
}
