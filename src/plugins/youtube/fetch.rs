//! Single download: yt-dlp fetches the audio track, ffmpeg converts it to MP3.

use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio::process::Command;

use crate::db::YtId;
use crate::dl_progress::{parse_ffmpeg_line, FfLine, TrackProgress};
use crate::process::{self, RunOpts};
use crate::tools::ytgate::Purpose;
use crate::{library, storage};

use super::ctx::SyncCtx;
use super::metadata::probe_duration;
use super::progress::{parse_ytdlp_line, YTDLP_PROGRESS_TEMPLATE};
use crate::media::link::watch_url;

/// Timeout for downloading ONE track. Generous (long mixes on a slow line) but finite.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// Timeout for the conversion (ffmpeg → mp3).
const CONVERT_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// Upper limit per downloaded file (before conversion). Covers mixes of several hours but keeps
/// a huge video from filling the SD card.
const MAX_FILESIZE: &str = "300M";
/// Free space that must remain on the media file system. Below it no download starts: a full
/// disk would also break the DB, the journal and backups.
const MIN_FREE_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// Maximum length of an error text for UI and DB.
const MAX_ERROR_CHARS: usize = 200;

/// Size of a non-empty file, otherwise `None`.
pub(super) async fn nonempty_len(p: &Path) -> Option<u64> {
    tokio::fs::metadata(p)
        .await
        .ok()
        .map(|m| m.len())
        .filter(|&n| n > 0)
}

/// Truncates an error text to [`MAX_ERROR_CHARS`] characters (not bytes).
fn clip(msg: &str) -> String {
    let t = msg.trim();
    match t.char_indices().nth(MAX_ERROR_CHARS) {
        Some((i, _)) => format!("{}…", &t[..i]),
        None => t.to_string(),
    }
}

/// The most informative error line of a yt-dlp run: the last `ERROR:` line of stderr, else its
/// last non-empty line, else the last info line of stdout (e.g. `[download] File is larger than
/// max-filesize …`, which yt-dlp does not report as an error), else a generic text.
fn ytdlp_failure(stderr: &[u8], last_info: Option<&str>) -> String {
    let err = String::from_utf8_lossy(stderr);
    if let Some(l) = err
        .lines()
        .rev()
        .find(|l| l.trim_start().starts_with("ERROR:"))
    {
        return clip(l.trim_start().trim_start_matches("ERROR:"));
    }
    if let Some(l) = err.lines().rev().find(|l| !l.trim().is_empty()) {
        return clip(l);
    }
    last_info.map_or_else(|| "Download failed (no audio file)".to_string(), clip)
}

/// Why a download did not happen.
#[derive(Debug, PartialEq)]
pub(super) enum DlError {
    /// Not enough space: NOT a failed attempt (the queue waits instead of marking everything as
    /// failed after three rounds); retried after [`NO_SPACE_WAIT`].
    NoSpace(String),
    /// No connection: NOT a failed attempt, otherwise every track would have failed for good
    /// after an outage.
    Offline(String),
    /// Tool or file error: counts as an attempt.
    Failed(String),
    /// YouTube protection: a block or cap is active, or YouTube just demanded the bot check.
    /// NOT a failed attempt; the worker pauses completely until the gate opens again.
    Blocked(String),
}

/// How long the worker waits without internet.
pub(super) const OFFLINE_WAIT: Duration = Duration::from_secs(120);

/// Was there no connection at all (as opposed to a rejection by YouTube)?
fn offline(msg: &str) -> bool {
    let m = msg.to_lowercase();
    [
        "name resolution",
        "failed to resolve",
        "name or service not known",
        "network is unreachable",
        "no route to host",
        "connection refused",
        "connection timed out",
    ]
    .iter()
    .any(|s| m.contains(s))
        || (m.contains("connection to") && m.contains("timed out"))
}

/// Wait before checking again after "not enough space".
pub(super) const NO_SPACE_WAIT: Duration = Duration::from_secs(300);

/// Downloads ONE video into the library (`<media>/library/<id>.mp3`) and reports live progress
/// ([`DownloadTracker`]):
///  1. already in the library (e.g. from another playlist) → done;
///  2. check free space ([`MIN_FREE_BYTES`]);
///  3. yt-dlp downloads ONLY the audio track (`-f bestaudio/best`) to
///     `<media>/.incoming/<id>/`, progress via `--newline --progress-template`;
///  4. ffmpeg converts to MP3 (`-q:a 5`), progress via `-progress`;
///  5. [`library::store`] stores it atomically (fsync + rename + fsync of the directory).
///
/// The work directory is always removed afterwards. Returns (file name, bytes, duration).
pub(super) async fn download_to_library(
    ctx: &SyncCtx,
    id: &YtId,
    hint_duration: Option<i64>,
) -> Result<(String, u64, Option<i64>), DlError> {
    let existing = library::library_dir(&ctx.media).join(id.mp3_name());
    if let Some(n) = nonempty_len(&existing).await {
        let dur = probe_duration(&ctx.tools, &existing)
            .await
            .or(hint_duration);
        return Ok((id.mp3_name(), n, dur));
    }
    if let Some(d) = storage::media_disk(&ctx.media).await {
        if d.avail_bytes < MIN_FREE_BYTES {
            return Err(DlError::NoSpace(format!(
                "Not enough free disk space ({:.1} GB free, {:.0} GB required)",
                d.avail_bytes as f64 / 1e9,
                MIN_FREE_BYTES as f64 / 1e9
            )));
        }
    }
    // Keep the gap to the previous download (no bursts at YouTube), then check the gate.
    ctx.space_downloads().await;
    let cmd = ctx
        .tools
        .ytdlp(Purpose::Download)
        .map_err(|d| DlError::Blocked(d.to_string()))?;
    let work = library::incoming_dir(&ctx.media).join(id.as_str());
    let _ = tokio::fs::remove_dir_all(&work).await;
    tokio::fs::create_dir_all(&work)
        .await
        .map_err(|e| DlError::Failed(format!("Work folder: {e}")))?;
    let res = fetch_and_convert(ctx, cmd, id, &work, hint_duration)
        .await
        .map_err(|msg| {
            if crate::tools::ytgate::trips(&msg, Purpose::Download) {
                DlError::Blocked(msg)
            } else if offline(&msg) {
                DlError::Offline(msg)
            } else {
                DlError::Failed(msg)
            }
        });
    if let Err(e) = tokio::fs::remove_dir_all(&work).await {
        tracing::debug!(dir = %work.display(), error = %e, "could not remove the work directory");
    }
    res
}

async fn fetch_and_convert(
    ctx: &SyncCtx,
    mut cmd: Command,
    id: &YtId,
    work: &Path,
    hint_duration: Option<i64>,
) -> Result<(String, u64, Option<i64>), String> {
    let yt = id.as_str().to_string();
    let url = watch_url(id);
    cmd.args([
        "-f",
        "bestaudio/best",
        "--no-playlist",
        "--newline",
        "--progress-template",
        YTDLP_PROGRESS_TEMPLATE,
        "--max-filesize",
        MAX_FILESIZE,
        "--socket-timeout",
        "30",
        "--retries",
        "3",
        "--no-warnings",
        "-o",
    ])
    .arg(work.join("%(id)s.%(ext)s"))
    .args(["--", url.as_str()]);
    let tracker = ctx.progress.clone();
    let mut last_info: Option<String> = None;
    let out = process::run_streaming(
        cmd,
        RunOpts::new(DOWNLOAD_TIMEOUT)
            .max_output(64 << 10)
            .allow_failure(),
        |line| match parse_ytdlp_line(line) {
            Some(t) => tracker.update(TrackProgress::downloading(
                &yt,
                t.downloaded,
                t.total,
                t.eta_secs,
            )),
            None => last_info = Some(line.to_string()),
        },
    )
    .await
    .map_err(|e| clip(&e.to_string()))?;
    let Some(src) = find_source_audio(work, id).await else {
        let msg = ytdlp_failure(&out.stderr, last_info.as_deref());
        ctx.tools.gate().report_failure(&msg, Purpose::Download);
        return Err(msg);
    };
    ctx.tools.gate().report_success();

    let duration = probe_duration(&ctx.tools, &src).await.or(hint_duration);
    let total_us = duration
        .and_then(|s| u64::try_from(s).ok())
        .map(|s| s * 1_000_000);
    ctx.progress
        .update(TrackProgress::converting(&yt, 0, total_us));
    let tmp = work.join(id.mp3_name());
    convert_with_progress(ctx, &yt, &src, &tmp, total_us).await?;

    let media = ctx.media.clone();
    let id2 = id.clone();
    let (name, len) = tokio::task::spawn_blocking(move || library::store(&media, &id2, &tmp))
        .await
        .map_err(|e| format!("Store: {e}"))?
        .map_err(|e| format!("Store: {e}"))?;
    Ok((name, len, duration))
}

/// Converts `src` to MP3 with ffmpeg (`-q:a 5`) and reports progress (`-progress pipe:1`:
/// `out_time_us` against the total duration).
async fn convert_with_progress(
    ctx: &SyncCtx,
    yt: &str,
    src: &Path,
    dst: &Path,
    total_us: Option<u64>,
) -> Result<(), String> {
    let mut cmd = Command::new(ctx.tools.ffmpeg());
    cmd.args([
        "-hide_banner",
        "-nostdin",
        "-nostats",
        "-loglevel",
        "error",
        "-y",
        "-i",
    ])
    .arg(src)
    .args([
        "-vn",
        "-c:a",
        "libmp3lame",
        "-q:a",
        "5",
        "-progress",
        "pipe:1",
    ])
    .arg(dst);
    let tracker = ctx.progress.clone();
    process::run_streaming(
        cmd,
        RunOpts::new(CONVERT_TIMEOUT).max_output(64 << 10),
        |line| {
            if let FfLine::OutTimeUs(us) = parse_ffmpeg_line(line) {
                tracker.update(TrackProgress::converting(yt, us, total_us));
            }
        },
    )
    .await
    .map_err(|e| clip(&format!("Conversion failed: {e}")))?;
    if nonempty_len(dst).await.is_none() {
        return Err("Conversion produced no audio".to_string());
    }
    Ok(())
}

/// Finds the audio file `<id>.<ext>` downloaded by yt-dlp in the work directory (known audio
/// and container extensions; `.part` does not count).
async fn find_source_audio(dir: &Path, yt_id: &YtId) -> Option<PathBuf> {
    for ext in [
        // Deliberately without "mp3": source and target (`<id>.mp3`) must never be the same
        // file.
        "webm", "m4a", "opus", "ogg", "mka", "mp4", "aac", "flac", "wav",
    ] {
        let p = dir.join(format!("{yt_id}.{ext}"));
        if nonempty_len(&p).await.is_some() {
            return Some(p);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ytdlp_failure_prefers_the_error_line_then_info() {
        let err = b"WARNING: x\nERROR: [youtube] abc: Video unavailable\n";
        assert_eq!(ytdlp_failure(err, None), "[youtube] abc: Video unavailable");
        let info = "[download] File is larger than max-filesize (1 bytes > 0 bytes). Aborting.";
        assert_eq!(ytdlp_failure(b"", Some(info)), info);
        assert_eq!(ytdlp_failure(b"", None), "Download failed (no audio file)");
    }

    #[test]
    fn error_text_is_truncated_by_characters() {
        let long = "ä".repeat(MAX_ERROR_CHARS + 5);
        let c = clip(&long);
        assert_eq!(c.chars().count(), MAX_ERROR_CHARS + 1); // + "…"
        assert!(c.ends_with('…'));
    }
}
