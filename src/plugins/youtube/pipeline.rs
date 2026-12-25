//! Sync pipeline: list the playlist, create placeholders, wake the worker.

use std::collections::HashSet;

use crate::db::{self, Db, PlaceholderTrack, PlaylistId};
use crate::dl_progress::{Phase, TrackProgress};
use crate::library;

use super::ctx::{acquire_permit, SyncCtx, SyncError};
use super::fetch::nonempty_len;
use super::listing::{enumerate, FlatEntry};
use crate::media::link::validate_youtube_url;

/// Default limit of tracks per sync (overridden by kv `ambient_max_tracks`).
const DEFAULT_MAX_TRACKS: usize = 100;

/// Shared pipeline core of [`sync`] (`replace=true`: REBUILD the playlist from exactly one URL)
/// and [`add_url`] (`replace=false`: APPEND at the end).
///
/// Steps: quickly enumerate the ids (flat-playlist), atomically create ALL placeholders
/// ([`db::sync_playlist_tracks`]), with `replace` release files no longer contained
/// ([`library::release`]), rebuild the plan, then wake the [`download_worker`]. That is where
/// tracks are downloaded one by one, with progress; each finished song is appended without
/// interruption.
async fn cache_pipeline(ctx: SyncCtx, id: PlaylistId, source_url: String, replace: bool) {
    if validate_youtube_url(&source_url).is_err() {
        tracing::warn!(playlist = %id, "sync: dropped an invalid source URL");
        return; // The endpoint validates already; this is defense in depth.
    }
    if let Err(e) = run_pipeline(&ctx, &id, &source_url, replace).await {
        tracing::error!(playlist = %id, error = %e, "sync aborted");
        ctx.set_status(&id, "error", Some(&e.user_message()));
    }
}

async fn run_pipeline(
    ctx: &SyncCtx,
    id: &PlaylistId,
    source_url: &str,
    mut replace: bool,
) -> Result<(), SyncError> {
    if db::try_get_playlist(&ctx.db, id.as_str())?.is_none() {
        return Ok(());
    }
    ctx.set_status(id, "syncing", Some("downloading …"));
    let max = max_tracks(&ctx.db)?;

    let mut entries = {
        // Listing shares the permit with the worker (one yt-dlp at a time).
        let Some(_permit) = acquire_permit(ctx.gate).await else {
            return Ok(());
        };
        match enumerate(&ctx.tools, source_url).await {
            Ok((e, complete)) => {
                // An incomplete list deletes nothing, it only adds.
                replace &= complete;
                e
            }
            Err(msg) => {
                tracing::warn!(playlist = %id, error = %msg, "sync: yt-dlp refused");
                ctx.set_status(id, "error", Some(&msg));
                return Ok(());
            }
        }
    };
    entries.truncate(max);
    if entries.is_empty() {
        ctx.set_status(
            id,
            "error",
            Some("no songs found (private/blocked/no network?)"),
        );
        return Ok(());
    }

    let before = if replace {
        db::try_playlist_yt_ids(&ctx.db, id.as_str())?
    } else {
        Vec::new()
    };
    let placeholders: Vec<PlaceholderTrack> = entries.iter().map(FlatEntry::placeholder).collect();
    let fresh_ids = db::sync_playlist_tracks(&ctx.db, id.as_str(), replace, &placeholders)?;
    if replace {
        let kept: HashSet<&str> = entries.iter().map(|e| e.id.as_str()).collect();
        let gone: Vec<String> = before
            .into_iter()
            .filter(|y| !kept.contains(y.as_str()))
            .collect();
        let removed = library::release(&ctx.db, &ctx.media, &gone)?;
        if removed > 0 {
            tracing::info!(playlist = %id, removed, "library: removed files no longer in use");
        }
    }
    if replace || !fresh_ids.is_empty() {
        ctx.notify("tracks_added");
    }
    // With `replace`, this makes the engine leave the deleted old files; with append it is a
    // no-op (`file=""` is filtered in `resolve_plan`).
    ctx.rebuild_if_active(id)?;
    recount(ctx, id).await?;
    ctx.wake();
    Ok(())
}

/// The playlists that have an address and never got their songs: created while nothing
/// fetched (a playlist file taken in with YouTube off), or just before a restart.
pub(super) fn never_synced(db: &Db) -> Vec<PlaylistId> {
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

/// Limit of tracks per sync (kv `ambient_max_tracks`, otherwise 100).
fn max_tracks(db: &Db) -> db::DbResult<usize> {
    Ok(db::try_kv_get(db, "ambient_max_tracks")?
        .and_then(|v| v.parse().ok())
        .unwrap_or(DEFAULT_MAX_TRACKS))
}

/// REBUILDS a playlist from its (single) URL: placeholders here, downloading in the worker.
/// Manual playlists (empty URL, only additions from the extension) have no source to rebuild
/// from; for them a sync resets failed downloads and wakes the worker, see [`retry_failed`].
pub(super) async fn sync(ctx: SyncCtx, id: PlaylistId) {
    let url = match db::try_get_playlist(&ctx.db, id.as_str()) {
        Ok(Some(p)) => p.url,
        Ok(None) => return,
        Err(e) => {
            tracing::error!(playlist = %id, error = %e, "sync: could not read the playlist");
            return;
        }
    };
    if url.trim().is_empty() {
        if let Err(e) = retry_failed(&ctx, &id).await {
            tracing::error!(playlist = %id, error = %e, "retrying failed downloads aborted");
            ctx.set_status(&id, "error", Some(&e.user_message()));
        }
        return;
    }
    cache_pipeline(ctx, id, url, true).await;
}

/// Appends ONE video or ONE playlist URL to the end of an existing playlist (accumulating, the
/// counterpart of [`sync`]). Used when the browser extension sends a link to PiDash.
pub(super) async fn add_url(ctx: SyncCtx, id: PlaylistId, source_url: String) {
    cache_pipeline(ctx, id, source_url, false).await;
}

/// Resets all permanently failed downloads of a playlist (new attempts) and wakes the worker.
/// Missing files without an error are in the queue anyway.
async fn retry_failed(ctx: &SyncCtx, id: &PlaylistId) -> Result<(), SyncError> {
    if db::try_get_playlist(&ctx.db, id.as_str())?.is_none() {
        return Ok(());
    }
    for t in db::try_tracks_for(&ctx.db, id.as_str())? {
        if t.file.is_empty() && t.dl_error.is_some() {
            db::try_reset_download(&ctx.db, &t.yt_id)?;
            ctx.progress
                .update(TrackProgress::phase_only(&t.yt_id, Phase::Queued));
        }
    }
    recount(ctx, id).await?;
    ctx.notify("tracks_added");
    ctx.wake();
    Ok(())
}

/// Retries a single failed download ("Retry" button). `Ok(false)`: nothing to reset (the track
/// already has a file or has no error).
pub(super) fn retry_track(ctx: &SyncCtx, yt_id: &str) -> db::DbResult<bool> {
    let n = db::try_reset_download(&ctx.db, yt_id)?;
    if n > 0 {
        // Push "waiting" to all UIs right away instead of just forgetting the entry: the client
        // would otherwise keep the old "failed" state until the next worker cycle.
        ctx.progress
            .update(TrackProgress::phase_only(yt_id, Phase::Queued));
        ctx.wake();
    }
    Ok(n > 0)
}

/// Recounts the tracks and bytes of a playlist (DB plus sizes of the library files) and sets
/// the status: `syncing` while downloads are waiting, otherwise `ready` or `error`.
pub(super) async fn recount(ctx: &SyncCtx, id: &PlaylistId) -> Result<(), SyncError> {
    let tracks = db::try_tracks_for(&ctx.db, id.as_str())?;
    let count = i64::try_from(tracks.len()).unwrap_or(i64::MAX);
    let mut bytes = 0i64;
    let mut ready = 0i64;
    for t in &tracks {
        let Some(path) = library::file_path(&ctx.media, &t.file) else {
            continue; // empty (placeholder) or not a plain file name
        };
        if let Some(n) = nonempty_len(&path).await {
            bytes = bytes.saturating_add(i64::try_from(n).unwrap_or(i64::MAX));
            ready += 1;
        }
    }
    db::try_update_stats(&ctx.db, id.as_str(), count, bytes, db::now())?;
    let pending = db::try_pending_count(&ctx.db, id.as_str())?;
    if pending > 0 {
        ctx.set_status(
            id,
            "syncing",
            Some(&format!("downloading {ready}/{count} …")),
        );
    } else if ready > 0 {
        let msg = if ready < count {
            format!("{ready} of {count} songs")
        } else {
            format!("{count} songs")
        };
        ctx.set_status(id, "ready", Some(&msg));
    } else {
        ctx.set_status(id, "error", Some("no songs downloaded"));
    }
    Ok(())
}
