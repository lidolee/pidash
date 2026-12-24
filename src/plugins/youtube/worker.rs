//! Download worker: processes the persistent queue.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use crate::db::{self, PlaylistId, YtId};
use crate::dl_progress::{Phase, TrackProgress};
use crate::library;
use crate::tools::ytgate::Purpose;

use super::ctx::{acquire_permit, SyncCtx, SyncError};
use super::fetch::{download_to_library, DlError, NO_SPACE_WAIT, OFFLINE_WAIT};
use super::metadata::oembed_title;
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

/// The playlists that have an address and never got their songs: created while nothing
/// fetched (a playlist file taken in with YouTube off), or just before a restart.
pub(super) fn never_synced(db: &db::Db) -> Vec<PlaylistId> {
    let all = db::try_list_playlists(db).unwrap_or_else(|e| {
        tracing::error!(error = %e, "could not read the playlists");
        Vec::new()
    });
    let waiting = all
        .into_iter()
        .filter(|p| p.status == "new" && p.track_count == 0 && !p.url.trim().is_empty());
    waiting
        .filter_map(|p| PlaylistId::parse(&p.id).ok())
        .collect()
}

/// Download worker: processes the persistent queue (DB: tracks with `file=''` and no permanent
/// error), ONE video at a time (single permit), in playback order. Runs for the whole process
/// lifetime; after a restart it automatically resumes where it stopped. It is woken via
/// [`SyncCtx::wake`] and also checks every [`WORKER_IDLE`].
pub(super) async fn download_worker(ctx: SyncCtx) {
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
            tokio::select! {
                _ = ctx.wake.notified() => {}
                _ = tokio::time::sleep(wait) => {}
            }
            continue;
        };
        // YouTube protection: gate closed or cap reached -> the WHOLE worker rests until it
        // opens (no track loses an attempt).
        if let Some(denied) = ctx.tools.gate().closed(Purpose::Download) {
            // Every waiting track shows why and until when.
            for p in &pending {
                ctx.progress.update(TrackProgress {
                    error: Some(denied.to_string()),
                    ..TrackProgress::phase_only(&p.yt_id, Phase::Queued)
                });
            }
            paused = true;
            let left = denied.until_ms() - chrono::Utc::now().timestamp_millis();
            let wait = Duration::from_millis(left.max(1000) as u64).min(WORKER_IDLE);
            tracing::info!(
                yt_id = %job.yt_id,
                wait_s = wait.as_secs(),
                "downloads paused (YouTube protection)"
            );
            tokio::select! {
                _ = ctx.wake.notified() => {}
                _ = tokio::time::sleep(wait) => {}
            }
            continue;
        }
        if std::mem::take(&mut paused) {
            for p in &pending {
                ctx.progress
                    .update(TrackProgress::phase_only(&p.yt_id, Phase::Queued));
            }
        }
        let Some(_permit) = acquire_permit(ctx.gate).await else {
            return;
        };
        match process_job(&ctx, &job, &mut not_before).await {
            Ok(Job::Done) => {}
            // The other tracks would fare no better.
            Ok(Job::Offline) => {
                drop(_permit);
                tokio::select! {
                    _ = ctx.wake.notified() => {}
                    _ = tokio::time::sleep(OFFLINE_WAIT) => {}
                }
            }
            Err(e) => {
                tracing::error!(yt_id = %job.yt_id, error = %e, "download job aborted (DB)");
                tokio::time::sleep(WORKER_IDLE).await;
            }
        }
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
            let playlists = db::try_set_downloaded(
                &ctx.db,
                id.as_str(),
                &file,
                i64::try_from(len).unwrap_or(i64::MAX),
                duration,
            )?;
            ctx.progress
                .update(TrackProgress::phase_only(id.as_str(), Phase::Done));
            if playlists.is_empty() {
                // The track or playlist was deleted WHILE downloading: nothing references the
                // file just stored -> release it right away, otherwise it would stay forever
                // (there is deliberately no orphan cleanup).
                library::release(&ctx.db, &ctx.media, &[id.as_str().to_string()])?;
                return Ok(Job::Done);
            }
            for pl in &playlists {
                if let Ok(pid) = PlaylistId::parse(pl) {
                    ctx.rebuild_if_active(&pid)?;
                    recount(ctx, &pid).await?;
                }
            }
            ctx.notify("track_ready");
            // Polish the title via oEmbed AFTER appending (fixes cryptic flat titles without
            // slowing down the audio path).
            if let Some(t) = oembed_title(&ctx.tools, &watch_url(&id)).await {
                for pl in &playlists {
                    db::try_set_track_title(&ctx.db, pl, id.as_str(), &t)?;
                }
                ctx.notify("track_title");
            }
        }
        Err(DlError::NoSpace(msg)) => {
            tracing::warn!(yt_id = %id, error = %msg, "download is waiting for free space");
            not_before.insert(
                id.as_str().to_string(),
                std::time::Instant::now() + NO_SPACE_WAIT,
            );
            ctx.progress.update(TrackProgress {
                error: Some(msg),
                ..TrackProgress::phase_only(id.as_str(), Phase::Queued)
            });
        }
        Err(DlError::Offline(msg)) => {
            tracing::warn!(yt_id = %id, error = %msg, "download is waiting for the internet");
            ctx.progress.update(TrackProgress {
                error: Some("No internet connection".into()),
                ..TrackProgress::phase_only(id.as_str(), Phase::Queued)
            });
            return Ok(Job::Offline);
        }
        Err(DlError::Blocked(msg)) => {
            // Not a failed attempt: the loop pauses via `closed`. After that, the other tracks
            // go first (ordered by `not_before`).
            not_before.insert(id.as_str().to_string(), std::time::Instant::now());
            tracing::warn!(yt_id = %id, error = %msg, "download held back (YouTube protection)");
            ctx.progress.update(TrackProgress {
                error: Some(msg),
                ..TrackProgress::phase_only(id.as_str(), Phase::Queued)
            });
        }
        Err(DlError::Failed(msg)) => {
            let attempts = db::try_record_download_failure(&ctx.db, id.as_str(), &msg)?;
            tracing::warn!(yt_id = %id, attempts, error = %msg, "download failed");
            if attempts >= db::MAX_DOWNLOAD_ATTEMPTS {
                not_before.remove(id.as_str());
                ctx.progress.update(TrackProgress::failed(id.as_str(), msg));
                for pl in db::try_playlists_with_yt(&ctx.db, id.as_str())? {
                    if let Ok(pid) = PlaylistId::parse(&pl) {
                        recount(ctx, &pid).await?;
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
