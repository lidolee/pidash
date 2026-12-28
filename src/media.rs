//! What sources of picture and sound share, below all of them: the handover of sound to the audio
//! engine ([`feed`]) and the parsing of addresses ([`link`]).

pub mod feed;
pub mod link;
pub mod pipeline;

use std::sync::Arc;

use crate::db::{Db, DbResult};
use crate::AppState;

/// A source of the player that brings its own sound through a [`feed::Feed`] instead of files or
/// a radio stream. Its sources are called `<prefix><id>`, such as `livetv:tv-a`.
pub(crate) trait MediaSource: Send + Sync + 'static {
    /// With the colon: `livetv:`.
    fn prefix(&self) -> &'static str;
    /// The sound that the engine plays for these sources.
    fn feed(&self) -> Arc<feed::Feed>;
    /// May this source be selected?
    fn knows(&self, state: &AppState, id: &str) -> DbResult<bool>;
    /// Name for the now-playing answer; none for an id it does not know.
    fn title(&self, state: &AppState, id: &str) -> Option<String>;
    /// May it go on after a restart without anyone asking for it?
    fn resumes(&self, db: &Db, id: &str) -> bool;
    /// Someone selected `id`, or left these sources (`None`): wakes the pipeline.
    fn selected(&self, id: Option<&str>);
    /// Has `id`, which is selected, failed for good? Only slow, silent attempts are left.
    fn gave_up(&self, id: &str) -> bool;
}

/// The id of `source` among the sources that start with `prefix`. An id has the shape of a
/// video id ([`crate::db::YtId`]), so that it fits into a path and a file name unchanged;
/// anything else is not a source of this kind.
pub fn id_in<'a>(prefix: &str, source: &'a str) -> Option<&'a str> {
    let id = source.strip_prefix(prefix)?;
    crate::db::YtId::parse(id).ok().map(|_| id)
}

/// Sample rate of the PCM sent to the engine (as for radio).
pub const SAMPLE_RATE: u64 = 48_000;
/// Frames per chunk (like the radio reader: 4096 stereo frames ≈ 85 ms). The engine calculates
/// back with exactly this chunk size ([`feed::head_frames`]).
pub const CHUNK_FRAMES: usize = 4096;

/// Buffer between ffmpeg and the engine in chunks (≈ 8 s). It is this large because ffmpeg only
/// writes a video segment once the NEXT keyframe has arrived (source: 5 s GOP). For the video
/// of a given audio position to be available as a finished segment, ffmpeg must be ahead of the
/// audible sound by more than one segment. The channel fills up (ffmpeg reads ~15 s behind the
/// live edge and can run ahead) and so maintains this lead.
pub const AUDIO_BUFFER_CHUNKS: usize = 94;
