//! Where tracks come from: a feature that can fetch them from an address into the library. The
//! library, the playlists and their routes belong to the core and work without one.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use crate::db::PlaylistId;
use crate::error::AppError;
use crate::AppState;

/// Work in the background, started with `tokio::spawn`.
pub(crate) type Job = Pin<Box<dyn Future<Output = ()> + Send>>;

pub(crate) trait TrackFetcher: Send + Sync + 'static {
    /// Can it fetch from this address? `Err` = why not, as the text of a 400.
    fn accepts(&self, url: &str) -> Result<(), String>;
    /// Brings the playlist in line with its address.
    fn sync(&self, state: &Arc<AppState>, playlist: PlaylistId) -> Job;
    /// Adds what is at `url` to the playlist.
    fn add(&self, state: &Arc<AppState>, playlist: PlaylistId, url: String) -> Job;
    /// Tries a failed track again.
    fn retry(&self, state: &Arc<AppState>, id: &str) -> Result<(), AppError>;
    /// There may be new work.
    fn wake(&self);
    /// Address of the picture of a track it fetched, for the pages.
    fn picture(&self, id: &str) -> String;
}
