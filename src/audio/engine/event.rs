//! Announcements, what follows them, and tests: compute, report and play events.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use rodio::Source;

use super::radio_reader::drain_live;
use super::{decode, file_name, AudioFile, Engine, DUCK, GAP};
use crate::announce::{playable, Announcement, Sound};
use crate::audio::events::{
    active_event_label, duck_signal, event_drifted, event_pauses_ambient, followers, scan_events,
    stream_stays_live, DuckSignal, EventScan, EventSpan,
};
use crate::audio::health::Fault;
use crate::audio::radio::stream_file_label;

/// Assumed duration if a file does not state one (or is missing).
const DEFAULT_SECS: f64 = 180.0;
/// Interval between checks of the sound files (seconds).
const CHECK_EVERY: f64 = 30.0;
/// Interval between attempts to play a running event after all.
const RETRY_EVERY: f64 = 5.0;

/// Result of the last check of a sound file.
struct Checked {
    path: PathBuf,
    /// Size and modification time: unchanged = do not decode again.
    stamp: (u64, SystemTime),
    /// Duration according to the file, if it states one.
    secs: Option<f64>,
}

/// The sound files. Files uploaded or replaced after startup take effect without a restart. A
/// custom file takes precedence over the bundled one.
pub(super) struct SoundFiles {
    pub(super) sounds: Vec<Sound>,
    dirs: [PathBuf; 2],
    /// Decodable files only.
    good: HashMap<&'static str, Checked>,
    checked_at: f64,
}

impl SoundFiles {
    pub(super) fn new(sounds: Vec<Sound>, dirs: [PathBuf; 2]) -> Self {
        Self {
            sounds,
            dirs,
            good: HashMap::new(),
            checked_at: f64::NEG_INFINITY,
        }
    }

    /// Checks all files. Returns those that cannot be played, and the damaged custom files the
    /// bundled ones stand in for.
    pub(super) fn check(&mut self, mono: f64) -> (Vec<&'static str>, Vec<&'static str>) {
        self.checked_at = mono;
        let (mut broken, mut damaged) = (Vec::new(), Vec::new());
        for name in self.sounds.iter().map(|s| s.file) {
            let old = self.good.remove(name);
            let found = self.dirs.iter().find_map(|d| checked(d.join(name), &old));
            match found {
                Some(c) => {
                    let own = self.dirs[0].join(name);
                    if c.path != own && own.symlink_metadata().is_ok() {
                        damaged.push(name);
                    }
                    self.good.insert(name, c);
                }
                None => broken.push(name),
            }
        }
        (broken, damaged)
    }

    /// Duration of what is actually played for `file`.
    fn known_secs(&self, file: &str) -> Option<f64> {
        playable(&self.sounds, file)
            .find_map(|f| self.good.get(f))
            .and_then(|c| c.secs)
    }

    pub(super) fn secs(&self, file: &str) -> f64 {
        self.known_secs(file).unwrap_or(DEFAULT_SECS)
    }

    /// Opens `file` or the best substitute.
    pub(super) fn open(&self, file: &str) -> Option<(&'static str, AudioFile)> {
        playable(&self.sounds, file)
            .flat_map(|f| self.dirs.iter().map(move |d| (f, d.join(f))))
            .find_map(|(f, path)| Some((f, decode(&path)?)))
    }
}

/// The file, if it can be played; not decoded again if unchanged since `old`.
fn checked(path: PathBuf, old: &Option<Checked>) -> Option<Checked> {
    let meta = std::fs::metadata(&path).ok()?;
    let stamp = (meta.len(), meta.modified().ok()?);
    let same = old.as_ref().filter(|c| c.path == path && c.stamp == stamp);
    let secs = match same {
        Some(c) => c.secs,
        None => decode(&path)?.total_duration().map(|d| d.as_secs_f64()),
    };
    Some(Checked { path, stamp, secs })
}

impl Engine {
    /// Recomputes the events every 2 s.
    pub(super) fn refresh_events(&mut self, now: f64, mono: f64) {
        if mono - self.event.files.checked_at >= CHECK_EVERY {
            self.check_files(mono);
        }
        // `abs`: if the clock jumps back on the first sync, recompute at once.
        if (now - self.event.evs_calc).abs() > 2.0 {
            let s = self.sh.settings.read().clone();
            let at = chrono::DateTime::from_timestamp(now as i64, 0).unwrap_or_default();
            self.event.evs = self.sh.plugins.announcements(&s, at);
            let files = &self.event.files;
            self.event.followers = followers(&self.event.evs, |f| files.secs(f), GAP);
            self.event
                .followers
                .retain(|e| files.good.contains_key(e.file));
            self.event.evs_calc = now;
        }
    }

    fn check_files(&mut self, mono: f64) {
        let (broken, damaged) = self.event.files.check(mono);
        if !damaged.is_empty() && damaged != self.sh.status.damaged_files() {
            tracing::warn!(files = ?damaged, "Custom sound files are damaged, playing the bundled ones");
        }
        self.sh.status.set_broken_files(broken, damaged);
    }

    /// Scans the events, reports the running one to the dashboard and returns it with the scan.
    pub(super) fn scan_active_event(&mut self, now: f64) -> (EventScan, Option<Announcement>) {
        // Include the test (immediate, not cached) so that it runs in sync with the browsers like a
        // real announcement.
        let te = { self.sh.test_event.read().clone() };

        // Followers count as real events. The test (te) is played but does NOT trigger Bluetooth
        // ducking. Stopped by hand: this announcement and its follower are over, the next one is
        // not.
        let (from, until) = self.event.stopped;
        let items: Vec<(&Announcement, bool)> = self
            .event
            .evs
            .iter()
            .filter(|e| e.epoch != from)
            .map(|e| (e, true))
            .chain(
                self.event
                    .followers
                    .iter()
                    .filter(|e| !(from..=until).contains(&e.epoch))
                    .map(|e| (e, true)),
            )
            .chain(te.iter().map(|e| (e, false)))
            .collect();
        let scan = scan_events(
            items.iter().map(|(e, real)| EventSpan {
                epoch: e.epoch,
                dur: self.event.files.secs(e.file),
                real: *real,
            }),
            now,
            DUCK,
        );
        let active = scan.active.map(|i| items[i].0.clone());
        // Report it to the dashboard (write only on change).
        {
            let (label, test) = active_event_label(&items, scan.active);
            let mut n = self.sh.now_shared.write();
            if n.event != label || n.event_test != test {
                n.event = label;
                n.event_test = test;
            }
        }
        (scan, active)
    }

    /// Sends signals to the btduck task.
    pub(super) fn signal_ducking(&mut self, now: f64, scan: &EventScan) {
        // Bluetooth volume ducking (70 %). The btduck task sets and restores the volume; this only
        // sends the signals:
        // - "on" at the first active tick, then every 60 s as a heartbeat. It keeps the task's
        //   emergency restore from firing, since the length of the follower is unknown.
        // - "off" at the real end of the sequence IMMEDIATELY, so the music does not play on at
        //   that volume. Only the 5 s gap before a follower is bridged: if the next real
        //   event is due within GAP (plus rounding margin), stay ducked, otherwise the
        //   volume would pump 70 -> old -> 70.
        match duck_signal(
            scan.real_active,
            self.event.duck_on,
            now,
            self.event.last_hb,
            scan.next_epoch,
            GAP,
        ) {
            Some(DuckSignal::On) => {
                let _ = self.sh.duck_tx.send(true);
                self.event.duck_on = true;
                self.event.last_hb = now;
            }
            Some(DuckSignal::Off) => {
                let _ = self.sh.duck_tx.send(false);
                self.event.duck_on = false;
            }
            None => {}
        }
    }

    /// Does an event pause the running ambient (or does the stream stay live)?
    pub(super) fn event_pauses_ambient(&self) -> bool {
        event_pauses_ambient(stream_stays_live(
            self.stream.cur_stream.is_some(),
            self.stream
                .radio_reader
                .as_ref()
                .is_some_and(|r| r.live.is_some() && r.vod),
        ))
    }

    /// An event is active (announcement, follower or test): mute ambient and play it at the
    /// synchronized offset.
    pub(super) fn play_event(&mut self, ev: &Announcement, a_now: f64, mono: f64, master: f32) {
        self.out.ambient.set_volume(0.0);
        // Adopt a new source right away: it shows up at once and live TV gets drained. It is only
        // heard afterwards.
        self.apply_plan_change();
        let fed = self.sh.feed(self.stream.cur_stream.as_deref()).is_some();
        if self.sh.now_shared.read().source != self.list.cur_source {
            let file = match &self.stream.cur_stream {
                Some(_) => Some(stream_file_label(&self.list.cur_source, fed).to_string()),
                None => {
                    let first = self.list.plan_files.first();
                    first.filter(|p| p.exists()).map(|p| file_name(p))
                }
            };
            let mut n = self.sh.now_shared.write();
            n.source.clear();
            // Without a music file nothing plays afterwards either.
            if let Some(file) = file {
                n.source.push_str(&self.list.cur_source);
                n.file = file;
            } else {
                n.file.clear();
            }
        }
        // PAUSE tracks instead of letting them run on muted, so they continue at the same position
        // afterwards. `play_ambient` resumes them unless the user paused. Live radio
        // deliberately runs on muted (its chunks are discarded below).
        if self.event_pauses_ambient() {
            self.out.ambient.pause();
            let mut n = self.sh.now_shared.write();
            n.paused = true;
            n.position_ms = self.out.ambient.get_pos().as_millis() as u64;
        }
        // Discard incoming radio chunks meanwhile so the station continues roughly live afterwards;
        // otherwise it would lag by the length of the announcement.
        if let Some(rr) = self
            .stream
            .radio_reader
            .as_mut()
            .filter(|r| r.live.is_none())
        {
            // Discarded chunks count as a sign of life for the watchdog. Live TV is drained below
            // at a controlled pace.
            while rr.rx.try_recv().is_ok() {
                self.stream.radio_sup.on_chunk(mono);
            }
        }
        // Live TV: take the channel if needed and report the anchor (the announcement has
        // priority). A live stream is drained silently in real time,
        // a regular video is held.
        drain_live(
            &mut self.stream.radio_reader,
            self.sh.feed(self.stream.cur_stream.as_deref()),
            &self.out.ambient,
            mono,
        );
        if fed {
            self.stream.radio_sup.hold(mono);
        }
        let off = (a_now - ev.epoch as f64).max(0.0);
        if self.event.cur_event_epoch != ev.epoch {
            self.start_event(ev, off, mono, master);
        } else if !self.out.events.empty() {
            self.out.events.set_volume(master);
            let pos = self.out.events.get_pos().as_secs_f64();
            if event_drifted(pos, off) {
                let _ = self.out.events.try_seek(Duration::from_secs_f64(off));
            }
        }
    }

    /// Puts the event's file (or the best substitute) on the event sink. If that fails, it stays
    /// silent and retries every [`RETRY_EVERY`].
    fn start_event(&mut self, ev: &Announcement, off: f64, mono: f64, master: f32) {
        self.out.events.clear();
        if mono < self.event.retry_at {
            return;
        }
        let Some((file, d)) = self.event.files.open(ev.file) else {
            self.event.retry_at = mono + RETRY_EVERY;
            self.check_files(mono);
            tracing::error!(
                label = %ev.label, file = ev.file, dirs = ?self.event.files.dirs,
                "Announcement not playable (file missing or broken)"
            );
            return;
        };
        if file != ev.file {
            tracing::warn!(label = %ev.label, file = ev.file, substitute = file, "Sound file not playable, using a substitute");
            // So that the duration matches the substitute.
            self.check_files(mono);
        }
        self.out.events.append(d);
        let _ = self.out.events.try_seek(Duration::from_secs_f64(off));
        self.out.events.set_volume(master);
        self.out.events.play();
        self.event.cur_event_epoch = ev.epoch;
    }

    /// Stop: ends the running real announcement and its follower.
    pub(super) fn stop_event(&mut self) {
        let epoch = self.event.cur_event_epoch;
        let real = self.event.evs.iter().chain(&self.event.followers);
        if let Some(e) = real.into_iter().find(|e| e.epoch == epoch) {
            let end = epoch + (self.event.files.secs(e.file) + GAP).ceil() as i64;
            self.event.stopped = (epoch, end + 5);
        }
    }

    /// Records whether the running real announcement can actually be heard.
    pub(super) fn watch_event(
        &mut self,
        scan: &EventScan,
        active: Option<&Announcement>,
        mono: f64,
    ) {
        let real = active.filter(|_| scan.real_active);
        let fault = real.and_then(|ev| {
            if self.sh.status.output_down_for().is_some() {
                Some(Fault::Output)
            } else if self.event.cur_event_epoch != ev.epoch
                // Empty too early = truncated file. Without a known duration the window is only an
                // estimate, and "empty" simply means the end.
                || (self.out.events.empty() && self.event.files.known_secs(ev.file).is_some())
            {
                Some(Fault::File)
            } else {
                None
            }
        });
        let status = &self.sh.status;
        self.event.watch.observe(
            mono,
            real.map(|e| (e.epoch, e.label.as_str())),
            fault,
            |r| status.push(r),
        );
    }
}
