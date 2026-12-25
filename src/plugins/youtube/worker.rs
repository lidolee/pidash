//! Download worker: takes one video after the other from the persistent queue and decides what
//! follows a failure. Downloading itself is in `fetch.rs`, filling the queue in `pipeline.rs`.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use tokio::sync::mpsc;

use crate::db::{self, PlaylistId, YtId};
use crate::dl_progress::{Phase, TrackProgress};
use crate::library;
use crate::tools::ytgate::Purpose;

use super::ctx::{acquire_permit, SyncCtx, SyncError};
use super::fetch::{download_to_library, nonempty_len, DlError, NO_SPACE_WAIT, OFFLINE_WAIT};
use super::metadata::{oembed_title, probe_duration};
use super::pipeline::recount;
use crate::media::link::watch_url;

/// Pause when nothing is pending (a safety net in addition to being woken).
const WORKER_IDLE: Duration = Duration::from_secs(60);

/// Wait after the n-th failed attempt: base × 4^(n−1) (by default 30 s, 2 min). Kept in memory
/// (monotonic clock), NEVER as a timestamp in the DB: without an RTC the wall clock can jump,
/// so only "how long since the failure" counts, not "until when".
fn retry_delay(base: Duration, attempts: i64) -> Duration {
    let exp = u32::try_from(attempts.saturating_sub(1).clamp(0, 6)).unwrap_or(6);
    base.saturating_mul(4u32.saturating_pow(exp))
}

/// A song that can be played and the playlists it is in; its title is still to be asked for.
type Untitled = (YtId, Vec<String>);

/// Works through the queue and, beside it, asks for the titles of the songs from the library: many
/// slow requests in a row must not keep the next song waiting.
pub(super) async fn download_worker(ctx: SyncCtx) {
    let (untitled, waiting) = mpsc::unbounded_channel();
    tokio::select! {
        () = work_through_queue(&ctx, untitled) => {}
        () = ask_for_titles(&ctx, waiting) => {}
    }
}

/// Asks for one title after the other.
async fn ask_for_titles(ctx: &SyncCtx, mut waiting: mpsc::UnboundedReceiver<Untitled>) {
    while let Some((id, playlists)) = waiting.recv().await {
        if let Err(e) = polish_title(ctx, &id, &playlists).await {
            tracing::error!(yt_id = %id, error = %e, "could not save the title");
        }
    }
}

/// Processes the persistent queue (DB: tracks with `file=''` and no permanent error), ONE video at
/// a time (single permit), in playback order. Runs for the whole process lifetime; after a restart
/// it automatically resumes where it stopped. It is woken via [`SyncCtx::wake`] and also checks
/// every [`WORKER_IDLE`].
async fn work_through_queue(ctx: &SyncCtx, untitled: mpsc::UnboundedSender<Untitled>) {
    let mut not_before: HashMap<String, std::time::Instant> = HashMap::new();
    let mut paused = false;
    loop {
        let pending = match db::try_pending_downloads(&ctx.db) {
            Ok(p) => p,
            Err(e) => {
                tracing::error!(error = %e, "could not read the download queue");
                tokio::time::sleep(WORKER_IDLE).await;
                continue;
            }
        };
        match take_from_library(ctx, &pending, &untitled).await {
            Ok(false) => {}
            Ok(true) => continue,
            Err(e) => {
                tracing::error!(error = %e, "could not enter the songs of the library");
                tokio::time::sleep(WORKER_IDLE).await;
                continue;
            }
        }
        let keep: HashSet<&str> = pending.iter().map(|p| p.yt_id.as_str()).collect();
        ctx.progress.prune_queued(&keep);
        not_before.retain(|yt, _| keep.contains(yt.as_str()));
        for p in &pending {
            ctx.progress.ensure_queued(&p.yt_id);
        }
        let now = std::time::Instant::now();
        // First whatever never failed, then the failure longest ago: a single rejected video
        // does not hold up the others.
        let job = pending
            .iter()
            .filter(|p| not_before.get(&p.yt_id).is_none_or(|t| *t <= now))
            .min_by_key(|p| not_before.get(&p.yt_id))
            .cloned();
        let Some(job) = job else {
            let wait = not_before
                .values()
                .map(|t| t.saturating_duration_since(now))
                .min()
                .unwrap_or(WORKER_IDLE)
                .min(WORKER_IDLE);
            rest(ctx, wait).await;
            continue;
        };
        // YouTube protection: gate closed or cap reached -> the WHOLE worker rests until it
        // opens (no track loses an attempt).
        if let Some(denied) = ctx.tools.gate().closed(Purpose::Download) {
            // Every waiting track shows why and until when.
            for p in &pending {
                ctx.progress.update(held_up(&p.yt_id, denied.to_string()));
            }
            paused = true;
            let left = denied.until_ms() - chrono::Utc::now().timestamp_millis();
            let wait = Duration::from_millis(left.max(1000) as u64).min(WORKER_IDLE);
            tracing::info!(
                yt_id = %job.yt_id,
                wait_s = wait.as_secs(),
                "downloads paused (YouTube protection)"
            );
            rest(ctx, wait).await;
            continue;
        }
        if std::mem::take(&mut paused) {
            for p in &pending {
                ctx.progress
                    .update(TrackProgress::phase_only(&p.yt_id, Phase::Queued));
            }
        }
        let Some(permit) = acquire_permit(ctx.gate).await else {
            return;
        };
        let result = process_job(ctx, &job, &mut not_before).await;
        // Before any waiting: a sync needs it to list its playlist.
        drop(permit);
        match result {
            Ok(Job::Done) => {}
            // The other tracks need the internet too: whatever is in the library is done already.
            Ok(Job::Offline) => rest(ctx, OFFLINE_WAIT).await,
            Err(e) => {
                tracing::error!(yt_id = %job.yt_id, error = %e, "download job aborted (DB)");
                tokio::time::sleep(WORKER_IDLE).await;
            }
        }
    }
}

/// Finishes every waiting song whose file is already there, for example from another playlist.
/// That needs nothing from YouTube, so neither a block nor a missing connection holds it up; the
/// titles are left to `untitled`. `true` if there were any.
async fn take_from_library(
    ctx: &SyncCtx,
    pending: &[db::PendingDownload],
    untitled: &mpsc::UnboundedSender<Untitled>,
) -> Result<bool, SyncError> {
    let mut any = false;
    for job in pending {
        let Ok(id) = YtId::parse(&job.yt_id) else {
            continue;
        };
        let path = library::library_dir(&ctx.media).join(id.mp3_name());
        let Some(len) = nonempty_len(&path).await else {
            continue;
        };
        let duration = probe_duration(&ctx.tools, &path).await.or(job.duration);
        let playlists = downloaded(ctx, &id, &id.mp3_name(), len, duration)?;
        // Fails only when the worker is ending.
        let _ = untitled.send((id, playlists));
        any = true;
    }
    Ok(any)
}

/// Until there may be new work, at most `wait`.
async fn rest(ctx: &SyncCtx, wait: Duration) {
    tokio::select! {
        _ = ctx.wake.notified() => {}
        _ = tokio::time::sleep(wait) => {}
    }
}

/// Still in the queue, and why: not the fault of the track.
fn held_up(yt_id: &str, why: impl Into<String>) -> TrackProgress {
    TrackProgress {
        error: Some(why.into()),
        ..TrackProgress::phase_only(yt_id, Phase::Queued)
    }
}

/// How to continue after a track.
#[derive(Debug, PartialEq)]
pub(super) enum Job {
    Done,
    /// No internet: the whole worker waits.
    Offline,
}

/// Downloads a video and records the result in DB, plan, statistics and UI.
pub(super) async fn process_job(
    ctx: &SyncCtx,
    job: &db::PendingDownload,
    not_before: &mut HashMap<String, std::time::Instant>,
) -> Result<Job, SyncError> {
    let Ok(id) = YtId::parse(&job.yt_id) else {
        // Impossible via the API (placeholders are only created from a YtId), but never get
        // stuck in an endless loop.
        db::try_record_download_failure(&ctx.db, &job.yt_id, "invalid video id")?;
        return Ok(Job::Done);
    };
    ctx.progress
        .update(TrackProgress::phase_only(id.as_str(), Phase::Downloading));
    match download_to_library(ctx, &id, job.duration).await {
        Ok((file, len, duration)) => {
            not_before.remove(id.as_str());
            let playlists = downloaded(ctx, &id, &file, len, duration)?;
            polish_title(ctx, &id, &playlists).await?;
        }
        Err(DlError::NoSpace(msg)) => {
            tracing::warn!(yt_id = %id, error = %msg, "download is waiting for free space");
            not_before.insert(
                id.as_str().to_string(),
                std::time::Instant::now() + NO_SPACE_WAIT,
            );
            ctx.progress.update(held_up(id.as_str(), msg));
        }
        Err(DlError::Offline(msg)) => {
            tracing::warn!(yt_id = %id, error = %msg, "download is waiting for the internet");
            ctx.progress
                .update(held_up(id.as_str(), "No internet connection"));
            return Ok(Job::Offline);
        }
        Err(DlError::Blocked(msg)) => {
            // Not a failed attempt: the loop pauses via `closed`. After that, the other tracks
            // go first (ordered by `not_before`).
            not_before.insert(id.as_str().to_string(), std::time::Instant::now());
            tracing::warn!(yt_id = %id, error = %msg, "download held back (YouTube protection)");
            ctx.progress.update(held_up(id.as_str(), msg));
        }
        Err(DlError::Failed(msg)) => {
            let attempts = db::try_record_download_failure(&ctx.db, id.as_str(), &msg)?;
            tracing::warn!(yt_id = %id, attempts, error = %msg, "download failed");
            if attempts >= db::MAX_DOWNLOAD_ATTEMPTS {
                not_before.remove(id.as_str());
                ctx.progress.update(TrackProgress::failed(id.as_str(), msg));
                for pl in db::try_playlists_with_yt(&ctx.db, id.as_str())? {
                    if let Ok(pid) = PlaylistId::parse(&pl) {
                        recount(ctx, &pid)?;
                    }
                }
                ctx.notify("track_failed");
            } else {
                not_before.insert(
                    id.as_str().to_string(),
                    std::time::Instant::now() + retry_delay(ctx.retry_base, attempts),
                );
                ctx.progress
                    .update(TrackProgress::phase_only(id.as_str(), Phase::Queued));
            }
        }
    }
    Ok(Job::Done)
}

/// Records a finished file and lets the playlists with the track play it. Returns them.
fn downloaded(
    ctx: &SyncCtx,
    id: &YtId,
    file: &str,
    len: u64,
    duration: Option<i64>,
) -> Result<Vec<String>, SyncError> {
    let playlists = db::try_set_downloaded(
        &ctx.db,
        id.as_str(),
        file,
        i64::try_from(len).unwrap_or(i64::MAX),
        duration,
    )?;
    ctx.progress
        .update(TrackProgress::phase_only(id.as_str(), Phase::Done));
    if playlists.is_empty() {
        // The track or playlist was deleted WHILE downloading: nothing references the file just
        // stored -> release it right away, otherwise it would stay forever (there is deliberately
        // no orphan cleanup).
        library::release(&ctx.db, &ctx.media, &[id.as_str().to_string()])?;
        return Ok(playlists);
    }
    for pl in &playlists {
        if let Ok(pid) = PlaylistId::parse(pl) {
            ctx.rebuild_if_playing(&pid)?;
            recount(ctx, &pid)?;
        }
    }
    ctx.notify("track_ready");
    Ok(playlists)
}

/// Asks oEmbed for the title AFTER the track was appended (fixes cryptic flat titles without
/// slowing down the audio path).
async fn polish_title(ctx: &SyncCtx, id: &YtId, playlists: &[String]) -> Result<(), SyncError> {
    if playlists.is_empty() {
        return Ok(());
    }
    if let Some(t) = oembed_title(&ctx.tools, &watch_url(id)).await {
        for pl in playlists {
            db::try_set_track_title(&ctx.db, pl, id.as_str(), &t)?;
        }
        ctx.notify("track_title");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wait_grows_with_each_attempt() {
        let b = Duration::from_secs(30);
        assert_eq!(retry_delay(b, 1), Duration::from_secs(30));
        assert_eq!(retry_delay(b, 2), Duration::from_secs(120));
        assert_eq!(retry_delay(b, 0), Duration::from_secs(30));
    }
}
