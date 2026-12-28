//! Sync pipeline: list the playlist, create placeholders, wake the worker.

use std::collections::HashSet;

use crate::db::{self, Db, Origin, PlaceholderTrack, PlaylistId};
use crate::dl_progress::{Phase, TrackProgress};
use crate::library;

use super::ctx::{acquire_permit, SyncCtx, SyncError};
use super::listing::{enumerate, FlatEntry};
use crate::media::link::validate_youtube_url;

/// Default limit of tracks per sync (overridden by kv `ambient_max_tracks`).
const DEFAULT_MAX_TRACKS: usize = 100;

/// Shared pipeline core of [`sync`] (`replace=true`: bring the playlist in line with exactly one
/// URL) and [`add_url`] (`replace=false`: APPEND at the end).
///
/// Steps: quickly enumerate the ids (flat-playlist), atomically enter them
/// ([`db::sync_playlist_tracks`]: new ones as placeholders, the others keep their file; songs the
/// user added by hand stay), with `replace` release files no longer contained
/// ([`library::release_all`]), rebuild the plan, then wake the [`download_worker`]. That is where tracks are downloaded one by one, with progress;
/// each finished song is appended without interruption.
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
    replace: bool,
) -> Result<(), SyncError> {
    if db::try_get_playlist(&ctx.db, id.as_str())?.is_none() {
        return Ok(());
    }
    ctx.set_status(id, "syncing", Some("downloading …"));
    let max = max_tracks(&ctx.db)?;

    let (mut entries, complete) = {
        // Listing shares the permit with the worker (one yt-dlp at a time).
        let Some(_permit) = acquire_permit(ctx.gate).await else {
            return Ok(());
        };
        match enumerate(&ctx.tools, source_url).await {
            Ok(listing) => listing,
            Err(msg) => {
                tracing::warn!(playlist = %id, error = %msg, "sync: yt-dlp refused");
                ctx.set_status(id, "error", Some(&msg));
                return Ok(());
            }
        }
    };
    if entries.is_empty() {
        ctx.set_status(
            id,
            "error",
            Some("no songs found (private/blocked/no network?)"),
        );
        return Ok(());
    }

    let before = db::try_playlist_yt_ids(&ctx.db, id.as_str())?;
    limit_new(&mut entries, max, &before);
    let origin = match replace {
        true => Origin::Source { complete },
        false => Origin::ByHand,
    };
    // An incomplete list deletes nothing, it only adds.
    let replace = replace && complete;
    let placeholders: Vec<PlaceholderTrack> = entries.iter().map(FlatEntry::placeholder).collect();
    let fresh_ids = db::sync_playlist_tracks(&ctx.db, id.as_str(), origin, &placeholders)?;
    if replace {
        let kept = db::try_playlist_yt_ids(&ctx.db, id.as_str())?;
        let kept: HashSet<String> = kept.into_iter().collect();
        let gone: Vec<String> = before.into_iter().filter(|y| !kept.contains(y)).collect();
        let removed = library::release_all(&ctx.db, ctx.media.clone(), gone).await?;
        if removed > 0 {
            tracing::info!(playlist = %id, removed, "library: removed files no longer in use");
        }
    }
    if replace || !fresh_ids.is_empty() {
        ctx.notify("tracks_added");
    }
    // With `replace` the order may have changed and songs may be gone; with append it changes
    // nothing (`file=""` is filtered in `resolve_plan`).
    ctx.rebuild_if_playing(id)?;
    recount(ctx, id)?;
    ctx.wake();
    Ok(())
}

/// Returns the playlists that have an address and never got any songs: created while nothing
/// fetched (a playlist file taken in with YouTube off), or waiting for their listing when the
/// service ended. Nothing is being listed at the start, so any other playlist that still says
/// `syncing` was interrupted too and gets the status that fits its songs, even if it has none.
pub(super) fn never_synced(db: &Db) -> db::DbResult<Vec<PlaylistId>> {
    let mut waiting = Vec::new();
    for p in db::try_list_playlists(db)? {
        let interrupted = p.status == "syncing";
        let can_be_listed = p.track_count == 0 && !p.url.trim().is_empty();
        if can_be_listed && (interrupted || p.status == "new") {
            waiting.extend(PlaylistId::parse(&p.id));
        } else if interrupted {
            db::try_refresh_stats(db, &p.id, None)?;
        }
    }
    Ok(waiting)
}

/// Cuts a listing to its first `max` songs, but keeps those the playlist already has: a song that
/// slid behind the limit has not left the source.
fn limit_new(entries: &mut Vec<FlatEntry>, max: usize, present: &[String]) {
    let present: HashSet<&str> = present.iter().map(String::as_str).collect();
    let mut index = 0..;
    entries.retain(|e| index.next().is_some_and(|i| i < max) || present.contains(e.id.as_str()));
}

/// Limit of tracks per sync (kv `ambient_max_tracks`, otherwise 100).
fn max_tracks(db: &Db) -> db::DbResult<usize> {
    Ok(db::try_kv_get(db, "ambient_max_tracks")?
        .and_then(|v| v.parse().ok())
        .unwrap_or(DEFAULT_MAX_TRACKS))
}

/// Brings a playlist in line with its (single) URL: listing here, downloading in the worker. Songs
/// the user added by hand stay.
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
        if let Err(e) = retry_failed(&ctx, &id) {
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
fn retry_failed(ctx: &SyncCtx, id: &PlaylistId) -> Result<(), SyncError> {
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
    recount(ctx, id)?;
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

/// Brings size and status of a playlist in line with its songs and tells the open pages.
pub(super) fn recount(ctx: &SyncCtx, id: &PlaylistId) -> db::DbResult<()> {
    db::try_refresh_stats(&ctx.db, id.as_str(), Some(db::now()))?;
    ctx.notify("sync_status");
    Ok(())
}
