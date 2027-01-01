//! The sound of a YouTube tab, sent by the browser extension (`extensions/youtube/`).
//!
//! The video plays in the browser of its owner, with their own account; the extension takes the
//! sound of that tab and sends it here as it plays. PiDash fetches nothing from YouTube for it:
//! no yt-dlp, no account and no cookies on the device. The sound goes to the engine like a radio
//! station and so to every speaker. Nothing of it is stored.
//!
//! The wall displays show the picture to it, silent, in YouTube's embedded player
//! ([`super::watch`]): the extension says where the video is, and the picture is held back by
//! the time the sound needs to the speakers. A video that may not be embedded plays without
//! its picture.
//!
//! One tab at a time. A session ends when the extension stops it, when somebody chooses another
//! source, or when no sound has arrived for [`SILENCE`]: the extension learns it from the answer
//! to its next piece of sound and lets go of the tab.

use std::sync::mpsc::{SyncSender, TrySendError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

use super::watch::{self, Watch};
use crate::db::{self, DbResult, YtId};
use crate::error::AppError;
use crate::media::feed::Feed;
use crate::media::{MediaSource, CHUNK_FRAMES};
use crate::{playback, AppState};

pub(super) mod api;

/// With the colon, before the id of the video.
pub(super) const PREFIX: &str = "tab:";
/// Without sound for this long, the browser is gone (closed, asleep, off the network).
const SILENCE: Duration = Duration::from_secs(10);
/// Samples of one chunk for the engine: stereo.
const CHUNK: usize = CHUNK_FRAMES * 2;
/// Longest title kept.
const TITLE_CHARS: usize = 200;
/// From the tab to the engine: the extension collects 200 ms, the engine keeps a few chunks.
const ON_THE_WAY: Duration = Duration::from_millis(600);

/// Where the video in the tab was when the extension last said so.
#[derive(Clone, Copy)]
struct Place {
    pos: f64,
    paused: bool,
    said: Instant,
}

impl Place {
    /// Where it is at `now`.
    fn at(&self, now: Instant) -> f64 {
        match self.paused {
            true => self.pos,
            false => self.pos + now.duration_since(self.said).as_secs_f64(),
        }
    }
}

/// What plays from the browser.
struct Live {
    id: String,
    title: String,
    /// To the engine.
    tx: SyncSender<Vec<f32>>,
    /// Samples that do not fill a chunk yet.
    rest: Vec<f32>,
    /// When sound last arrived.
    heard: Instant,
    /// Unknown until the extension says it.
    place: Option<Place>,
}

#[derive(Default)]
struct Inner {
    /// Counts the sessions; the extension names its own with every piece of sound.
    session: u64,
    live: Option<Live>,
}

/// The state of this part of the plugin, and its source for the engine.
#[derive(Default)]
pub(super) struct Tab {
    feed: Arc<Feed>,
    inner: Mutex<Inner>,
}

/// The core and the state of this part of the plugin.
#[derive(Clone)]
pub(super) struct Ctx {
    core: Arc<AppState>,
    tab: Arc<Tab>,
    /// The picture on the wall displays.
    watch: watch::Ctx,
}

impl std::ops::Deref for Ctx {
    type Target = AppState;
    fn deref(&self) -> &AppState {
        &self.core
    }
}

/// A video whose sound is about to come.
#[derive(Deserialize)]
pub(super) struct Start {
    id: String,
    #[serde(default)]
    title: String,
}

/// What a page or the extension reads.
#[derive(Serialize, Debug, PartialEq)]
pub(super) struct View {
    /// `null`: nothing comes from a browser.
    session: Option<u64>,
    id: Option<String>,
    title: String,
}

fn source_for(id: &str) -> String {
    format!("{PREFIX}{id}")
}

/// Signed 16 bit, little endian, to the samples of the engine.
fn samples(pcm: &[u8]) -> impl Iterator<Item = f32> + '_ {
    let (pairs, _) = pcm.as_chunks::<2>();
    pairs
        .iter()
        .map(|b| f32::from(i16::from_le_bytes(*b)) / 32768.0)
}

impl Tab {
    pub(super) fn with(self: &Arc<Self>, core: &Arc<AppState>, watch: &Arc<Watch>) -> Ctx {
        Ctx {
            core: core.clone(),
            tab: self.clone(),
            watch: watch.with(core),
        }
    }

    pub(super) fn view(&self) -> View {
        let g = self.inner.lock();
        View {
            session: g.live.as_ref().map(|_| g.session),
            id: g.live.as_ref().map(|l| l.id.clone()),
            title: g.live.as_ref().map(|l| l.title.clone()).unwrap_or_default(),
        }
    }

    /// A new session for `id`. The same video keeps its way to the engine, so a second click
    /// does not interrupt the sound.
    fn begin(&self, id: &str, title: String) -> u64 {
        let mut g = self.inner.lock();
        g.session += 1;
        let tx = match g.live.take() {
            Some(old) if old.id == id => old.tx,
            _ => self.feed.install(true).1,
        };
        g.live = Some(Live {
            id: id.to_owned(),
            title,
            tx,
            rest: Vec::with_capacity(CHUNK),
            heard: Instant::now(),
            place: None,
        });
        g.session
    }

    /// Forgets the session; the source of it, if there was one.
    fn end(&self) -> Option<String> {
        let live = self.inner.lock().live.take()?;
        self.feed.clear();
        Some(source_for(&live.id))
    }

    /// Sound of the session `session`, cut into the chunks of the engine. While the engine
    /// does not take any (pause, an announcement), it is dropped: this is live sound.
    fn hear(&self, session: u64, pcm: &[u8]) -> Result<(), AppError> {
        if !pcm.len().is_multiple_of(4) {
            return Err(AppError::BadRequest("Not 16 bit stereo sound".into()));
        }
        let mut g = self.inner.lock();
        let current = g.session == session;
        let Some(live) = g.live.as_mut().filter(|_| current) else {
            return Err(AppError::Conflict(
                "The sound from this browser was stopped".into(),
            ));
        };
        live.heard = Instant::now();
        live.rest.extend(samples(pcm));
        while live.rest.len() >= CHUNK {
            let chunk: Vec<f32> = live.rest.drain(..CHUNK).collect();
            if let Err(TrySendError::Disconnected(_)) = live.tx.try_send(chunk) {
                tracing::debug!("the engine let go of the sound from the browser");
            }
        }
        Ok(())
    }

    /// The extension says where the video of the session `session` is.
    fn place(&self, session: u64, pos: f64, paused: bool) -> Result<(), AppError> {
        if !pos.is_finite() || pos < 0.0 {
            return Err(AppError::BadRequest("Not a position in a video".into()));
        }
        let mut g = self.inner.lock();
        let current = g.session == session;
        let Some(live) = g.live.as_mut().filter(|_| current) else {
            return Err(AppError::Conflict(
                "The sound from this browser was stopped".into(),
            ));
        };
        live.place = Some(Place {
            pos,
            paused,
            said: Instant::now(),
        });
        Ok(())
    }

    /// Video, title, position and pause of what the speakers play at `now`, which left the tab
    /// `delay` ago. Without a word from the extension the video counts as started with the session.
    fn heard_now(&self, now: Instant, delay: Duration) -> Option<(String, String, f64, bool)> {
        let g = self.inner.lock();
        let live = g.live.as_ref()?;
        let (pos, paused) = match live.place {
            Some(p) => (p.at(now) - delay.as_secs_f64(), p.paused),
            None => (0.0, false),
        };
        Some((live.id.clone(), live.title.clone(), pos.max(0.0), paused))
    }

    /// The source of the session if it should end by itself: another source was chosen
    /// (`playing`), or the browser is silent.
    fn over(&self, playing: &str, now: Instant) -> Option<String> {
        let g = self.inner.lock();
        let live = g.live.as_ref()?;
        let ours = source_for(&live.id);
        let silent = now.duration_since(live.heard) > SILENCE;
        (playing != ours || silent).then_some(ours)
    }
}

impl MediaSource for Tab {
    fn prefix(&self) -> &'static str {
        PREFIX
    }

    fn feed(&self) -> Arc<Feed> {
        self.feed.clone()
    }

    /// Only the video whose sound is coming right now.
    fn knows(&self, _: &AppState, id: &str) -> DbResult<bool> {
        Ok(self.inner.lock().live.as_ref().is_some_and(|l| l.id == id))
    }

    fn title(&self, _: &AppState, id: &str) -> Option<String> {
        let g = self.inner.lock();
        let live = g.live.as_ref().filter(|l| l.id == id)?;
        // Never empty: a source without a title counts as "nothing plays".
        let title = Some(live.title.clone()).filter(|t| !t.is_empty());
        Some(title.unwrap_or_else(|| "YouTube".into()))
    }

    /// Never: after a restart no browser is sending.
    fn resumes(&self, _: &db::Db, _: &str) -> bool {
        false
    }

    /// Left: the extension learns it with its next piece of sound.
    fn selected(&self, id: Option<&str>) {
        if id.is_none() {
            self.end();
        }
    }

    /// Nothing is tried again here: silence ends the session.
    fn gave_up(&self, _: &str) -> bool {
        false
    }
}

/// The speakers play what the browser sends from now on. Returns the number of the session.
pub(super) fn start(state: &Ctx, s: Start) -> Result<u64, AppError> {
    let id = YtId::parse(&s.id).map_err(|_| AppError::BadRequest("Not a video".into()))?;
    let title: String = s.title.trim().chars().take(TITLE_CHARS).collect();
    let session = state.tab.begin(id.as_str(), title);
    if let Err(e) = playback::start_feed(state, &source_for(id.as_str())) {
        state.tab.end();
        return Err(e);
    }
    picture(state, Instant::now());
    Ok(session)
}

/// The extension says where the video is, and the picture follows.
pub(super) fn place(state: &Ctx, session: u64, pos: f64, paused: bool) -> Result<(), AppError> {
    state.tab.place(session, pos, paused)?;
    picture(state, Instant::now());
    Ok(())
}

/// Ends the session; what played before returns, paused.
pub(super) fn stop(state: &Ctx) -> Result<(), AppError> {
    if let Some(source) = state.tab.end() {
        playback::stop_feed(state, Some(&source))?;
    }
    picture(state, Instant::now());
    Ok(())
}

/// Ends a session that nobody feeds any more or that was left for another source.
pub(super) async fn run(state: Ctx) {
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    loop {
        tick.tick().await;
        step(&state, Instant::now());
    }
}

fn step(state: &Ctx, now: Instant) {
    let playing = db::ambient_source(&state.db).unwrap_or_default();
    if state.tab.over(&playing, now).is_some() {
        if let Err(e) = stop(state) {
            tracing::warn!(error = %e, "could not end the sound from the browser");
        }
    }
    picture(state, now);
}

/// How long sound that leaves the tab now needs until the speakers play it.
fn delay(state: &Ctx) -> Duration {
    ON_THE_WAY + Duration::from_millis(state.output.delay_ms().max(0) as u64)
}

/// The wall displays show the video that the speakers play, where they play it; without a
/// session its picture closes. After an announcement the picture returns with the sound.
fn picture(state: &Ctx, now: Instant) {
    let shown = state.watch.watch().accompanies();
    let Some((id, title, pos, paused)) = state.tab.heard_now(now, delay(state)) else {
        if shown.is_some() {
            watch::close(&state.watch);
        }
        return;
    };
    if shown.as_deref() == Some(&id) {
        let at = chrono::Utc::now().timestamp_millis();
        state.watch.watch().keep(&id, pos, paused, at);
    } else {
        watch::accompany(&state.watch, &id, &title, pos, paused);
    }
}

#[cfg(test)]
mod tests;
