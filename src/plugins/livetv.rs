//! Live TV: a station or YouTube video as another ambient source. Stations of the directory
//! ([`station`]) play directly from the broadcaster, everything else goes through yt-dlp; both
//! through one [`Pipeline`].
//!
//! **Source switching:** live TV is an ambient source like a playlist or radio (kv
//! `ambient_source`), so only one ever plays. On start the player remembers the previous
//! source; stop restores it and pauses, so that nothing plays and the dashboard shows what it
//! showed before.

mod api;
mod epg;
mod keep;
mod poster;
mod station;
mod view;
mod watch;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use axum::Router;
use parking_lot::Mutex;

pub(crate) use self::station::all as stations;
use self::station::{by_id as station, is_station, OWN_ID};
use self::view::{channel, title_of};
use super::{Backup, Plugin, Task};
use crate::db::{self, DbResult};
use crate::error::AppError;
use crate::media::feed::Feed;
use crate::media::pipeline::store::Store;
use crate::media::pipeline::{hls_file, Alongside, Pipeline, Timing, Want, PLAYLIST};
use crate::media::MediaSource;
use crate::now_playing::{self, Part};
use crate::tools::Tools;
use crate::{playback, AppState};

/// Prefix of the ambient source: `livetv:<YouTube video id>`.
const SOURCE_PREFIX: &str = "livetv:";
/// Where normal videos are kept, in the media folder.
const VIDEOS_DIR: &str = "videos";

/// Public path under which the playlist is served.
const HLS_ROUTE: &str = "/livetv/hls";

/// Source for a video id.
fn source_for(id: &str) -> String {
    format!("{SOURCE_PREFIX}{id}")
}

/// Video id of a `livetv:` source, otherwise `None`.
fn id_of(source: &str) -> Option<&str> {
    crate::media::id_in(SOURCE_PREFIX, source)
}

pub(crate) struct LiveTv {
    tv: Arc<Tv>,
}

/// The core and the state of this plugin.
#[derive(Clone)]
pub(crate) struct Ctx {
    core: Arc<AppState>,
    pub(crate) tv: Arc<Tv>,
}

impl std::ops::Deref for Ctx {
    type Target = AppState;
    fn deref(&self) -> &AppState {
        &self.core
    }
}

/// The pipeline of live TV with what belongs to it: its sound for the engine, preview pictures
/// and the programme.
pub(crate) struct Tv {
    pipeline: Arc<Pipeline>,
    feed: Arc<Feed>,
    extras: Arc<Extras>,
    /// Wakes [`keep::run`].
    keep_wake: tokio::sync::Notify,
}

impl std::ops::Deref for Tv {
    type Target = Pipeline;
    fn deref(&self) -> &Pipeline {
        &self.pipeline
    }
}

impl LiveTv {
    /// As on the device: the directory from the environment, the installed tools.
    pub(super) fn from_env() -> Self {
        if cfg!(test) {
            // No environment: tools from the PATH, the sound discarded; the directory is only
            // created when a pipeline starts.
            let dir = std::env::temp_dir().join("pidash-livetv");
            return Self::new(dir, Tools::default(), false);
        }
        let dir = crate::env_config::global().livetv_dir();
        // Without the audio engine (dev build) the sound is discarded; the video still plays.
        let videos = crate::audio::media_dir().join(VIDEOS_DIR);
        Self::keeping(dir, Tools::from_env(), cfg!(feature = "audio"), videos)
    }

    /// Like [`LiveTv::new`], and normal videos are kept in `videos` and play from there.
    pub(crate) fn keeping(
        dir: PathBuf,
        tools: Tools,
        pcm_to_engine: bool,
        videos: PathBuf,
    ) -> Self {
        let store = Arc::new(Store::new(videos));
        let tv = Arc::new(Tv::new(dir, tools, pcm_to_engine, Some(store)));
        Self { tv }
    }

    /// `pcm_to_engine`: the sound goes to the engine instead of being discarded.
    pub(crate) fn new(dir: PathBuf, tools: Tools, pcm_to_engine: bool) -> Self {
        let tv = Arc::new(Tv::new(dir, tools, pcm_to_engine, None));
        Self { tv }
    }

    fn with(&self, core: &Arc<AppState>) -> Ctx {
        Ctx {
            core: core.clone(),
            tv: self.tv.clone(),
        }
    }
}

impl Plugin for LiveTv {
    fn id(&self) -> &'static str {
        "livetv"
    }

    fn routes(self: Arc<Self>, state: &Arc<AppState>) -> Router<Arc<AppState>> {
        api::router().with_state(self.with(state))
    }

    fn tasks(self: Arc<Self>, state: &Arc<AppState>) -> Vec<Task> {
        let (keeping, watching) = (self.with(state), self.with(state));
        let state = self.with(state);
        vec![
            // Keeps the yt-dlp/ffmpeg pipeline running exactly while the active source is a
            // live TV source.
            Task::new("livetv", move || {
                let (wanting, ending) = (state.clone(), state.clone());
                state.tv.pipeline.sweep_store();
                state.tv.pipeline.clone().run(
                    move || want(&wanting),
                    // A normal video has ended: same as POST /livetv/stop.
                    move |id| {
                        if let Err(e) = playback::stop_feed(&ending, Some(&source_for(id))) {
                            tracing::warn!(error = %e, "live TV: stopping after the end of the video failed");
                        }
                    },
                )
            }),
            Task::new("livetv-now", move || watch::run(watching.clone())),
            Task::new("livetv-keep", move || keep::run(keeping.clone())),
        ]
    }

    fn stop(self: Arc<Self>, state: &Arc<AppState>) {
        if let Err(e) = stop(state) {
            tracing::warn!(error = %e, "live TV: could not stop");
        }
    }

    fn backup(&self) -> Backup {
        Backup {
            tables: vec!["livetv_channels"],
            ..Backup::default()
        }
    }

    fn check_restored(&self, copy: &rusqlite::Connection) -> rusqlite::Result<usize> {
        let mut rows = copy.prepare("SELECT rowid, id, url FROM livetv_channels")?;
        let rows = rows.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        let mut n = 0;
        for row in rows.collect::<Result<Vec<_>, _>>()? {
            let (row, id, url) = row;
            // ffmpeg/yt-dlp open this address: never `file:` or the like.
            let web = url::Url::parse(&url).is_ok_and(|u| matches!(u.scheme(), "http" | "https"));
            if db::YtId::parse(&id).is_err() || !web {
                n += copy.execute("DELETE FROM livetv_channels WHERE rowid=?1", [row])?;
            }
        }
        Ok(n)
    }

    fn media_source(&self) -> Option<Arc<dyn MediaSource>> {
        Some(self.tv.clone())
    }

    fn now_playing_key(&self) -> Option<&'static str> {
        Some("livetv")
    }

    /// Live TV is the active source: video source (HLS), title, chosen height and sync target.
    /// Follows the plan, not the engine: the video appears before the first sound.
    fn now_playing(&self, state: &AppState, now_ms: i64) -> Part {
        let source = state.plan.read().source.clone();
        let part = self
            .tv
            .dto(&state.db, &source, now_ms, state.output.delay_ms());
        part.and_then(|p| now_playing::part(&p))
    }
}

impl MediaSource for Tv {
    fn prefix(&self) -> &'static str {
        SOURCE_PREFIX
    }

    fn feed(&self) -> Arc<Feed> {
        self.feed.clone()
    }

    /// A saved channel or a station from the directory?
    fn knows(&self, state: &AppState, id: &str) -> DbResult<bool> {
        Ok(channel(&state.db, id)?.is_some())
    }

    fn title(&self, state: &AppState, id: &str) -> Option<String> {
        let ch = channel(&state.db, id).ok()??;
        Some(self.title(&ch, chrono::Utc::now().timestamp_millis()))
    }

    /// A station with its own stream keeps running like radio; a video from YouTube is not
    /// resolved without a click. A saved station stays one after it has left the directory.
    fn resumes(&self, db: &db::Db, id: &str) -> bool {
        let saved = channel(db, id).ok().flatten();
        saved.is_some_and(|ch| is_station(&ch.id, &ch.url))
    }

    fn selected(&self, id: Option<&str>) {
        match id {
            Some(id) => self.user_click(id),
            None => self.wake(),
        }
    }

    /// The fast attempts of the pipeline are used up ([`crate::media::pipeline::Status::halted`]).
    fn gave_up(&self, id: &str) -> bool {
        self.status().is_some_and(|s| s.id == id && s.halted)
    }
}

/// Ends live TV if it is what plays: the previous source returns, paused.
fn stop(state: &AppState) -> Result<bool, AppError> {
    let running = db::ambient_source(&state.db)?;
    match id_of(&running) {
        Some(_) => playback::stop_feed(state, Some(&running)),
        None => Ok(false),
    }
}

/// Requested live TV source: active ambient source `livetv:<id>` with a database entry.
fn want(state: &AppState) -> Option<Want> {
    let source = state.plan.read().source.clone();
    let id = id_of(&source)?;
    if let Some(s) = station(id) {
        return Some(Want {
            id: s.id.clone(),
            url: s.url.clone(),
            direct: true,
        });
    }
    let ch = db::try_livetv_get(&state.db, id).ok()??;
    Some(Want {
        direct: is_station(&ch.id, &ch.url),
        id: ch.id,
        url: ch.url,
    })
}

#[cfg(test)]
pub(crate) fn of(state: &Arc<AppState>) -> Ctx {
    state.plugins.find::<LiveTv>().with(state)
}

/// Preview pictures and the programme of the selected station.
struct Extras {
    tools: Tools,
    /// Preview images `<id>.jpg` (see [`poster`]).
    poster_dir: PathBuf,
    /// ids whose preview image is being fetched.
    posters_busy: Mutex<HashSet<String>>,
    epg: Mutex<epg::Epg>,
}

/// Directory of the preview images next to the HLS directory (`…/livetv` -> `…/livetv-posters`;
/// cleaning up the HLS directory never touches it).
fn poster_dir_for(hls: &Path) -> PathBuf {
    let name = hls
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "livetv".into());
    hls.with_file_name(format!("{name}-posters"))
}

impl Tv {
    fn new(dir: PathBuf, tools: Tools, pcm_to_engine: bool, store: Option<Arc<Store>>) -> Self {
        let feed = Arc::new(Feed::new());
        let extras = Arc::new(Extras {
            tools: tools.clone(),
            poster_dir: poster_dir_for(&dir),
            posters_busy: Mutex::default(),
            epg: Mutex::default(),
        });
        let tv = Pipeline::new(feed.clone(), dir, tools, pcm_to_engine, Timing::default());
        let tv = match store {
            Some(store) => tv.keeping(store),
            None => tv,
        };
        Self {
            pipeline: Arc::new(tv.with(Arc::new(Beside(extras.clone())))),
            keep_wake: tokio::sync::Notify::new(),
            feed,
            extras,
        }
    }

    /// Directory of the preview images.
    fn poster_dir(&self) -> &Path {
        &self.extras.poster_dir
    }

    /// A video was added: the worker that fetches videos to the disk looks at once.
    fn keep_soon(&self) {
        self.keep_wake.notify_one();
    }

    /// Fetches the YouTube preview image in the background if there is none (or only an old
    /// one). At most one fetch per id at a time.
    fn ensure_poster(&self, id: &str) {
        self.extras.ensure_poster(id);
    }

    /// Programme currently on station `id` (if known).
    fn programme(&self, id: &str, now_ms: i64) -> Option<String> {
        let channel = station(id)?.epg.as_deref()?;
        let epg = self.extras.epg.lock();
        epg.now(channel, now_ms).map(str::to_string)
    }
}

impl Extras {
    fn ensure_poster(self: &Arc<Self>, id: &str) {
        let path = poster::poster_path(&self.poster_dir, id);
        // YouTube does not know our own ids: their image comes from the stream.
        if id.starts_with(OWN_ID) {
            return;
        }
        if poster::fresh(&path, poster::MAX_AGE) || !self.posters_busy.lock().insert(id.to_string())
        {
            return;
        }
        let (me, id) = (self.clone(), id.to_string());
        tokio::spawn(async move {
            let ok = poster::fetch_thumbnail(me.tools.curl(), &me.poster_dir, &id).await;
            tracing::debug!(id = %id, ok, "Live TV: preview image fetched");
            me.posters_busy.lock().remove(&id);
        });
    }

    /// Loads the programme of the selected station in the background if needed.
    fn refresh_epg(self: &Arc<Self>, id: &str) {
        let Some(e) = station(id).and_then(|s| s.epg.as_deref()) else {
            return;
        };
        if !self
            .epg
            .lock()
            .due(e, chrono::Utc::now().timestamp_millis())
        {
            return;
        }
        let me = self.clone();
        tokio::spawn(async move {
            match epg::fetch(me.tools.curl(), e).await {
                Ok(json) => {
                    let ok = me.epg.lock().store(e, &json);
                    tracing::debug!(epg = e, ok, "Live TV: programme loaded");
                }
                Err(err) => {
                    tracing::warn!(epg = e, error = %err, "Live TV: programme not loaded")
                }
            }
        });
    }

    /// A real picture of the running pipeline as the preview image (latest segment).
    fn capture_poster(self: &Arc<Self>, id: &str, dir: &Path) {
        let Ok(text) = std::fs::read_to_string(dir.join(PLAYLIST)) else {
            return;
        };
        let Some(seg) = poster::last_segment(&text)
            .filter(|n| hls_file(n).is_some())
            .map(|n| dir.join(n))
        else {
            return;
        };
        if !self.posters_busy.lock().insert(id.to_string()) {
            return;
        }
        let (me, id) = (self.clone(), id.to_string());
        let ffmpeg = self.tools.ffmpeg();
        tokio::spawn(async move {
            let t0 = Instant::now();
            let ok = poster::capture_frame(&ffmpeg, &seg, &me.poster_dir, &id).await;
            tracing::info!(id = %id, ok, ms = t0.elapsed().as_millis() as u64, "Live TV: preview image from the stream");
            me.posters_busy.lock().remove(&id);
        });
    }
}

/// What runs alongside the pipeline of live TV.
struct Beside(Arc<Extras>);

impl Alongside for Beside {
    fn selected(&self, id: &str) {
        self.0.ensure_poster(id);
    }

    fn round(&self, want: &Want) {
        if want.direct {
            self.0.refresh_epg(&want.id);
        }
    }

    /// A real, current picture as the preview for next time.
    fn picture(&self, id: &str, dir: &Path) {
        self.0.capture_poster(id, dir);
    }
}

#[cfg(test)]
mod tests;
