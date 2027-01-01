//! YouTube: search, and playlists as local audio (yt-dlp).
//!
//! Downloads the tracks of a playlist as MP3 into the library and maintains the DB (tracks plus
//! status and statistics). For the core it is the one that fetches tracks from an address
//! ([`TrackFetcher`]). yt-dlp itself belongs to the core (`tools.rs`): live TV and the picture from
//! Mecca start it too. Without this plugin, radio, the library, playlists, favourites and the
//! queue stay as they are; what is gone is searching YouTube and fetching from it.
//!
//! **Limits:** every external call (yt-dlp, ffmpeg, ffprobe, curl) goes through
//! [`crate::process::run`] with a timeout, `kill_on_drop` and an output cap; downloads are
//! limited by `--max-filesize`. A hanging tool therefore holds the single-permit semaphore for
//! at most its timeout, never until the next restart.
//!
//! **No automatic deletion:** downloaded MP3s stay until the user deletes the track or the
//! playlist.
//!
//! **Paths:** file names are built only from [`crate::db::YtId`]; file names from the DB are
//! checked with [`crate::library::safe_file_name`] before every file system access.

use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use tokio::sync::Notify;

use self::ctx::SyncCtx;
use self::pipeline::{add_url, never_synced, retry_track, sync};
use self::worker::download_worker;
use super::{Plugin, Task};
use crate::db::PlaylistId;
use crate::error::AppError;
use crate::library::fetch::{Job, TrackFetcher};
use crate::media::link::validate_youtube_url;
use crate::media::MediaSource;
use crate::tools::Tools;
use crate::{audio, AppState};

mod ctx;
mod fetch;
mod listing;
mod metadata;
mod pipeline;
mod progress;
#[cfg(test)]
mod route_tests;
mod search;
mod tab;
#[cfg(test)]
mod tests;
mod watch;
mod worker;

pub(crate) struct Youtube {
    fetch: Arc<Fetch>,
    /// The video on the wall displays.
    watch: Arc<watch::Watch>,
    /// The sound of a tab of the browser.
    tab: Arc<tab::Tab>,
}

/// What searching and fetching need besides the core.
struct Fetch {
    tools: Tools,
    /// Where the library is.
    media: PathBuf,
    /// Wakes the download worker (new placeholders, retry). `notify_one` remembers a wake-up
    /// even if no worker is waiting, so nothing gets lost.
    wake: Arc<Notify>,
    /// The playlists that wait for their first sync, as found at the start.
    waiting: parking_lot::Mutex<Vec<PlaylistId>>,
    /// "One yt-dlp at a time" for this plugin alone, and no pause between two downloads.
    #[cfg(test)]
    gate: Option<&'static tokio::sync::Semaphore>,
}

impl Youtube {
    pub(crate) fn from_env() -> Self {
        let fetch = Fetch {
            tools: Tools::from_env(),
            media: audio::media_dir(),
            wake: Arc::default(),
            waiting: Default::default(),
            #[cfg(test)]
            gate: None,
        };
        Self {
            fetch: Arc::new(fetch),
            watch: Arc::default(),
            tab: Arc::default(),
        }
    }

    /// With these tools, a library in `media`, and apart from every other test.
    #[cfg(test)]
    fn for_test(tools: Tools, media: PathBuf) -> Self {
        let fetch = Fetch {
            tools,
            media,
            wake: Arc::default(),
            waiting: Default::default(),
            gate: Some(ctx::own_gate()),
        };
        Self {
            fetch: Arc::new(fetch),
            watch: Arc::default(),
            tab: Arc::default(),
        }
    }
}

impl Fetch {
    /// Context for the pipeline and the worker: the database, the plan and the live
    /// notifications of the core.
    fn ctx(&self, state: &Arc<AppState>) -> SyncCtx {
        let st = state.clone();
        let ctx = SyncCtx::new(
            state.db.clone(),
            state.plan.clone(),
            Arc::new(move |reason| st.notify_playlists_changed(reason)),
            self.media.clone(),
            self.tools.clone(),
            state.infra.downloads.clone(),
            self.wake.clone(),
        );
        #[cfg(test)]
        let ctx = match self.gate {
            Some(gate) => ctx
                .with_gate(gate)
                .with_download_gap(std::time::Duration::ZERO),
            None => ctx,
        };
        ctx
    }
}

impl TrackFetcher for Fetch {
    fn accepts(&self, url: &str) -> Result<(), String> {
        validate_youtube_url(url)
    }

    fn sync(&self, state: &Arc<AppState>, playlist: PlaylistId) -> Job {
        Box::pin(sync(self.ctx(state), playlist))
    }

    fn add(&self, state: &Arc<AppState>, playlist: PlaylistId, url: String) -> Job {
        Box::pin(add_url(self.ctx(state), playlist, url))
    }

    fn retry(&self, state: &Arc<AppState>, id: &str) -> Result<(), AppError> {
        retry_track(&self.ctx(state), id)?;
        Ok(())
    }

    fn wake(&self) {
        self.wake.notify_one();
    }

    fn picture(&self, id: &str) -> String {
        format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg")
    }
}

impl Plugin for Youtube {
    fn id(&self) -> &'static str {
        "youtube"
    }

    fn routes(self: Arc<Self>, state: &Arc<AppState>) -> Router<Arc<AppState>> {
        let watch = watch::api::router().with_state(self.watch.with(state));
        let tab = tab::api::router().with_state(self.tab.with(state, &self.watch));
        search::router(self.fetch.tools.clone())
            .merge(watch)
            .merge(tab)
    }

    /// Before any request can create a playlist: those that waited while nothing fetched.
    fn start(self: Arc<Self>, state: &Arc<AppState>) {
        match never_synced(&state.db) {
            Ok(waiting) => *self.fetch.waiting.lock() = waiting,
            Err(e) => tracing::error!(error = %e, "could not read the playlists"),
        }
    }

    /// The download worker: works through the persistent queue (tracks without a file), continues
    /// after a restart and reports progress over SSE. Before that it syncs the playlists that
    /// waited for it.
    fn tasks(self: Arc<Self>, state: &Arc<AppState>) -> Vec<Task> {
        let watch = self.watch.with(state);
        let tab = self.tab.with(state, &self.watch);
        let state = state.clone();
        let watching = Task::new("youtube-watch", move || watch::run(watch.clone()));
        let hearing = Task::new("youtube-tab", move || tab::run(tab.clone()));
        let fetching = Task::new("download-worker", move || {
            let ctx = self.fetch.ctx(&state);
            // Once per start, not again when the worker is restarted.
            let waiting = std::mem::take(&mut *self.fetch.waiting.lock());
            async move {
                for playlist in waiting {
                    sync(ctx.clone(), playlist).await;
                }
                download_worker(ctx).await;
            }
        });
        vec![fetching, watching, hearing]
    }

    fn stop(self: Arc<Self>, state: &Arc<AppState>) {
        watch::close(&self.watch.with(state));
        if let Err(e) = tab::stop(&self.tab.with(state, &self.watch)) {
            tracing::warn!(error = %e, "could not end the sound from the browser");
        }
    }

    fn media_source(&self) -> Option<Arc<dyn MediaSource>> {
        Some(self.tab.clone())
    }

    fn showing(&self, _: &AppState) -> bool {
        self.watch.opened().is_some()
    }

    fn greeting(&self, _: &AppState) -> Option<(&'static str, String)> {
        Some(self.watch.event())
    }

    fn unavailable(&self, tools: &Tools) -> bool {
        !tools.has_ytdlp()
    }

    /// A playlist keeps its tracks but loses an address that yt-dlp must never be handed.
    fn check_restored(&self, copy: &rusqlite::Connection) -> rusqlite::Result<usize> {
        let mut read = copy.prepare("SELECT rowid, url FROM playlists WHERE url<>''")?;
        let rows = read.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        let rows: Vec<(i64, String)> = rows.collect::<rusqlite::Result<_>>()?;
        let mut n = 0;
        for (row, _) in rows
            .iter()
            .filter(|(_, url)| validate_youtube_url(url).is_err())
        {
            n += copy.execute("UPDATE playlists SET url='' WHERE rowid=?1", [row])?;
        }
        Ok(n)
    }

    fn fetcher(&self) -> Option<Arc<dyn TrackFetcher>> {
        Some(self.fetch.clone())
    }
}

/// The sound from the browser, as the tests reach it.
#[cfg(test)]
pub(in crate::plugins::youtube) fn tab_of(state: &Arc<AppState>) -> Arc<tab::Tab> {
    state.plugins.find::<Youtube>().tab.clone()
}

/// The sound from the browser together with the core, as the tests reach it.
#[cfg(test)]
pub(in crate::plugins::youtube) fn tab_ctx(state: &Arc<AppState>) -> tab::Ctx {
    let youtube = state.plugins.find::<Youtube>();
    youtube.tab.with(state, &youtube.watch)
}
