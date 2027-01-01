//! Videos kept on the device: a normal video from YouTube is fetched once and plays from the
//! disk ever after, without asking YouTube again.
//!
//! When a video has been resolved and starts to play from YouTube, a second ffmpeg copies the
//! same streams into a file (no transcoding, no second call of yt-dlp). The next time, the
//! pipeline finds the file and starts from it: that works while YouTube refuses the device, and
//! without a network. Live streams are never kept.
//!
//! A file that has not been played for [`KEEP`] is removed. File names are built only from a
//! video id ([`crate::db::YtId`]).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use parking_lot::Mutex;

use super::ytdlp::Resolved;
use crate::db::YtId;
use crate::process::{self, RunOpts};

/// A video nobody played for this long is removed: half a year.
pub const KEEP: Duration = Duration::from_secs(183 * 24 * 3600);
/// Longest time for one copy. A film of three hours arrives much faster than it plays.
const COPY_TIMEOUT: Duration = Duration::from_secs(3 * 3600);
/// Largest file kept (ffmpeg stops there): 8 GiB.
const MAX_BYTES: &str = "8589934592";
/// What a stored video is called as a format.
pub const STORED: &str = "stored";
const EXT: &str = "mp4";
/// A copy that is still being written.
const PART: &str = "part";

pub struct Store {
    dir: PathBuf,
    /// Videos being copied right now.
    busy: Mutex<HashSet<String>>,
}

impl Store {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            busy: Mutex::default(),
        }
    }

    fn file(&self, id: &str) -> Option<PathBuf> {
        YtId::parse(id).ok()?;
        Some(self.dir.join(format!("{id}.{EXT}")))
    }

    /// Is the video on the disk?
    pub fn has(&self, id: &str) -> bool {
        self.file(id).is_some_and(|f| f.is_file())
    }

    /// Is a copy being written right now?
    pub fn busy(&self) -> bool {
        !self.busy.lock().is_empty()
    }

    /// Removes the stored video (its owner deleted it from the list).
    pub fn forget(&self, id: &str) {
        if let Some(file) = self.file(id).filter(|_| !self.busy.lock().contains(id)) {
            let _ = std::fs::remove_file(file);
        }
    }

    /// The stored video as something the pipeline can start, if it is there. Counts as played
    /// now.
    pub fn stored(&self, id: &str) -> Option<Resolved> {
        let file = self.file(id)?;
        let open = std::fs::File::options().append(true).open(&file).ok()?;
        if let Err(e) = open.set_modified(SystemTime::now()) {
            tracing::debug!(id, error = %e, "video store: could not note the play");
        }
        let path = file.to_str()?.to_owned();
        Some(Resolved {
            video_url: path.clone(),
            audio_url: path,
            video_format: STORED.into(),
            audio_format: STORED.into(),
            height: None,
            is_live: false,
            video_headers: Vec::new(),
            audio_headers: Vec::new(),
            direct: false,
        })
    }

    /// Copies what `r` points to into the store, in the background. Not a live stream, not a
    /// station, and not twice at a time. `true` = a copy was started.
    pub fn keep(self: &Arc<Self>, ffmpeg: PathBuf, id: &str, r: &Resolved) -> bool {
        let Some(file) = self.file(id) else {
            return false;
        };
        if r.is_live || r.direct || file.exists() || !self.busy.lock().insert(id.to_owned()) {
            return false;
        }
        let (store, id, args) = (self.clone(), id.to_owned(), copy_args(r, &part(&file)));
        tokio::spawn(async move {
            let done = store.copy(ffmpeg, args, &file).await;
            store.busy.lock().remove(&id);
            match done {
                Ok(bytes) => tracing::info!(id, bytes, "video store: kept"),
                Err(e) => tracing::warn!(id, error = %e, "video store: not kept"),
            }
        });
        true
    }

    async fn copy(&self, ffmpeg: PathBuf, args: Vec<String>, file: &Path) -> Result<u64, String> {
        std::fs::create_dir_all(&self.dir).map_err(|e| e.to_string())?;
        let part = part(file);
        let mut cmd = tokio::process::Command::new(ffmpeg);
        cmd.args(args);
        let opts = RunOpts::new(COPY_TIMEOUT).max_output(64 << 10);
        let ran = process::run(cmd, opts).await.map_err(|e| e.to_string());
        let size = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
        let kept = ran.and_then(|_| match size {
            0 => Err("the copy is empty".to_string()),
            _ => std::fs::rename(&part, file).map_err(|e| e.to_string()),
        });
        if kept.is_err() {
            let _ = std::fs::remove_file(&part);
        }
        kept.map(|()| size)
    }

    /// Removes the videos nobody played since `now - keep`, and copies that were never finished.
    /// Returns how many files went.
    pub fn sweep(&self, now: SystemTime, keep: Duration) -> usize {
        let Ok(files) = std::fs::read_dir(&self.dir) else {
            return 0;
        };
        let busy = self.busy.lock().clone();
        let mut gone = 0;
        for entry in files.flatten() {
            let path = entry.path();
            let ext = path.extension().and_then(|e| e.to_str());
            let id = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or_default();
            // Only our own files, and never one that is being written.
            let ours = YtId::parse(id).is_ok() && matches!(ext, Some(EXT) | Some(PART));
            if !ours || busy.contains(id) {
                continue;
            }
            let played = entry.metadata().and_then(|m| m.modified()).ok();
            let old = played.is_some_and(|t| now.duration_since(t).is_ok_and(|age| age > keep));
            if (old || ext == Some(PART)) && std::fs::remove_file(&path).is_ok() {
                gone += 1;
            }
        }
        gone
    }
}

fn part(file: &Path) -> PathBuf {
    file.with_extension(PART)
}

/// ffmpeg arguments that copy picture and sound of `r` into the MP4 file `out`, as they are.
pub fn copy_args(r: &Resolved, out: &Path) -> Vec<String> {
    let mut a: Vec<String> = ["-hide_banner", "-nostdin", "-loglevel", "error", "-y"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let muxed = r.video_url == r.audio_url;
    a.extend(super::ffmpeg::input_args(&r.video_url, &r.video_headers));
    if !muxed {
        a.extend(super::ffmpeg::input_args(&r.audio_url, &r.audio_headers));
    }
    let audio = if muxed { "0:a:0" } else { "1:a:0" };
    let rest = [
        "-map",
        "0:v:0",
        "-map",
        audio,
        "-c",
        "copy",
        "-fs",
        MAX_BYTES,
        "-movflags",
        "+faststart",
        "-f",
        "mp4",
    ];
    a.extend(rest.iter().map(|s| s.to_string()));
    a.push(out.to_string_lossy().into_owned());
    a
}

#[cfg(test)]
mod tests;
