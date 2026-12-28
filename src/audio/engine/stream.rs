//! Radio and live TV on the ambient sink.

use super::radio_reader::{report_live, spawn_radio_reader, take_live_reader};
use super::Engine;
use crate::audio::radio::{stream_file_label, RadioAction, RadioSupervisor, ReaderState};

/// After this long without audio the UI shows it.
const STALL_SHOWN_SECS: f64 = 6.0;

impl Engine {
    /// Keeps the sink moderately filled from the stream channel (a few hundred ms ahead). On
    /// disconnect (ffmpeg ended despite -reconnect) the reader is restarted.
    pub(super) fn tick_stream(&mut self, mono: f64) {
        self.out.ambient.play();
        let state = self.fill_from_stream(mono);
        self.out.ambient.play();
        report_live(self.stream.radio_reader.as_ref(), &self.out.ambient);
        if self.stream.live_done.is_some() && self.out.ambient.empty() {
            if let Some((feed, g)) = self.stream.live_done.take() {
                feed.mark_drained(g);
            }
        }
        self.supervise_reader(mono, state);
        let fed = self.sh.feed(self.stream.cur_stream.as_deref()).is_some();
        let mut n = self.sh.now_shared.write();
        n.paused = false;
        n.source = self.list.cur_source.clone();
        n.file = stream_file_label(&self.list.cur_source, fed).to_string();
        // A source with a feed reports its own problems.
        n.stalled = !fed && self.stream.radio_sup.silent_for(mono) > STALL_SHOWN_SECS;
        n.gave_up = !fed && self.stream.radio_sup.gave_up();
        n.position_ms = 0; // live stream: no track position
    }

    /// Nobody listens to the station (pause, stop, the end of the sleep timer): its reader ends,
    /// and with it ffmpeg and the connection, which would otherwise stay open behind a full pipe
    /// for as long as the pause lasts. What it had sent is forgotten, so the next play calls the
    /// station at once and is live. A source with a feed keeps its pipeline: that is its plugin's.
    pub(super) fn hang_up(&mut self) {
        let reader = self.stream.radio_reader.as_ref();
        if reader.is_some_and(|r| r.live.is_none()) {
            self.stream.radio_reader = None; // drop: kill and reap
            self.stream.radio_sup = RadioSupervisor::new();
            self.stream.levels.restart();
            self.out.ambient.clear();
        }
    }

    /// Moves chunks from the reader into the sink and returns the reader's state.
    fn fill_from_stream(&mut self, mono: f64) -> ReaderState {
        let mut state = if self.stream.radio_reader.is_some() {
            ReaderState::Alive
        } else {
            ReaderState::Absent
        };
        // Live TV: take the pipeline's channel as soon as it is ready, not only after the radio
        // backoff.
        let feed = self.sh.feed(self.stream.cur_stream.as_deref());
        if let Some(feed) = feed.filter(|_| self.stream.radio_reader.is_none()) {
            self.stream.radio_reader = take_live_reader(feed);
            if self.stream.radio_reader.is_some() {
                self.stream.radio_sup.on_spawned(mono);
                state = ReaderState::Alive;
            }
        }
        if let Some(rr) = self.stream.radio_reader.as_mut() {
            // Normal playback: restart the drain pace, audio is not held.
            rr.pacer.reset();
            if let Some(live) = &rr.live {
                live.feed.set_held(live.gen, false);
            }
            while self.out.ambient.len() < 4 {
                match rr.rx.try_recv() {
                    Ok(chunk) => {
                        rr.note(chunk.len());
                        // Leveling keeps the length and delays by 5 ms.
                        let chunk = self.stream.levels.process(
                            &self.list.cur_source,
                            self.list.normalize,
                            chunk,
                        );
                        self.out
                            .ambient
                            .append(rodio::buffer::SamplesBuffer::new(2, 48_000, chunk));
                        self.stream.radio_sup.on_chunk(mono);
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        state = ReaderState::Disconnected;
                        if let Some(live) = &rr.live {
                            self.stream.live_done = Some((live.feed.clone(), live.gen));
                        }
                        break;
                    }
                }
            }
        }
        state
    }

    /// Restarts only after a backoff, or on a stall.
    fn supervise_reader(&mut self, mono: f64, state: ReaderState) {
        match self.stream.radio_sup.tick(mono, state) {
            RadioAction::Wait => {}
            RadioAction::Drop => {
                tracing::warn!(?state, "Radio: reader dropped, restarting after backoff");
                self.stream.radio_reader = None; // drop: kill and reap
            }
            RadioAction::Spawn => {
                let stream = self.stream.cur_stream.as_deref();
                self.stream.radio_reader = match self.sh.feed(stream) {
                    Some(feed) => take_live_reader(feed),
                    None => stream.and_then(|url| spawn_radio_reader(&self.stream.ffmpeg, url)),
                };
                if self.stream.radio_reader.is_some() {
                    self.stream.radio_sup.on_spawned(mono);
                } else {
                    self.stream.radio_sup.on_spawn_failed(mono);
                }
            }
        }
    }
}
