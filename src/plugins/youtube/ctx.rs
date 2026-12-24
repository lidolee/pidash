//! Shared context of pipeline and worker: DB, plan, notification and the single-permit lock for
//! yt-dlp.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use parking_lot::RwLock;

use crate::audio::{self, AmbientPlan};
use crate::db::{self, Db, PlaylistId};
use crate::dl_progress::DownloadTracker;

use crate::tools::Tools;

/// Feedback to the web UI (SSE `event: playlists`). A function instead of `AppState` so that
/// the pipeline stays testable without the web layer.
pub(super) type Notifier = Arc<dyn Fn(&'static str) + Send + Sync>;

/// Everything the pipeline and the download worker need.
#[derive(Clone)]
pub(super) struct SyncCtx {
    pub(super) db: Db,
    plan: Arc<RwLock<AmbientPlan>>,
    notify: Notifier,
    pub(super) media: PathBuf,
    pub(super) tools: Tools,
    pub(super) progress: Arc<DownloadTracker>,
    pub(super) wake: Arc<tokio::sync::Notify>,
    /// Base of the wait between attempts (see [`retry_delay`]).
    pub(super) retry_base: Duration,
    /// "One yt-dlp at a time": in production the process-wide [`SYNC_SEMAPHORE`]. Tests get
    /// their own; otherwise background syncs of other tests (API tests start real syncs) hold
    /// the permit and the download tests run into their 10 s limit.
    pub(super) gate: &'static tokio::sync::Semaphore,
    /// Minimum gap between two download starts (to go easy on YouTube).
    pub(super) download_gap: Duration,
    /// Start of the last download (for [`SyncCtx::space_downloads`]).
    last_download: Arc<parking_lot::Mutex<Option<std::time::Instant>>>,
}

/// Default base of the wait between download attempts.
const RETRY_BASE: Duration = Duration::from_secs(30);
/// Minimum gap between two downloads: no rapid fire of yt-dlp calls at YouTube.
const DOWNLOAD_GAP: Duration = Duration::from_secs(10);

impl SyncCtx {
    pub(super) fn new(
        db: Db,
        plan: Arc<RwLock<AmbientPlan>>,
        notify: Notifier,
        media: PathBuf,
        tools: Tools,
        progress: Arc<DownloadTracker>,
        wake: Arc<tokio::sync::Notify>,
    ) -> Self {
        Self {
            db,
            plan,
            notify,
            media,
            tools,
            progress,
            wake,
            retry_base: RETRY_BASE,
            gate: &SYNC_SEMAPHORE,
            download_gap: DOWNLOAD_GAP,
            last_download: Arc::new(parking_lot::Mutex::new(None)),
        }
    }

    /// A different minimum gap between downloads (tests).
    #[cfg(test)]
    pub(super) fn with_download_gap(mut self, gap: Duration) -> Self {
        self.download_gap = gap;
        self
    }

    /// Waits until [`DOWNLOAD_GAP`] has passed since the last download start and records this
    /// start.
    pub(super) async fn space_downloads(&self) {
        let wait = self
            .last_download
            .lock()
            .map(|t| self.download_gap.saturating_sub(t.elapsed()))
            .unwrap_or(Duration::ZERO);
        if !wait.is_zero() {
            tracing::debug!(
                wait_ms = wait.as_millis() as u64,
                "download: spacing requests to YouTube"
            );
            tokio::time::sleep(wait).await;
        }
        *self.last_download.lock() = Some(std::time::Instant::now());
    }

    /// A different wait base (tests: immediate retry).
    #[cfg(test)]
    pub(super) fn with_retry_base(mut self, base: Duration) -> Self {
        self.retry_base = base;
        self
    }

    /// Own single-permit lock (tests: isolated from other tests).
    #[cfg(test)]
    pub(super) fn with_own_gate(self) -> Self {
        self.with_gate(own_gate())
    }

    #[cfg(test)]
    pub(super) fn with_gate(mut self, gate: &'static tokio::sync::Semaphore) -> Self {
        self.gate = gate;
        self
    }

    /// Wakes the [`download_worker`] (new placeholders, retry).
    pub(super) fn wake(&self) {
        self.wake.notify_one();
    }

    pub(super) fn notify(&self, reason: &'static str) {
        (self.notify)(reason);
    }

    /// Rebuilds the plan if `id` is the active source (appends without interruption, see
    /// `audio::classify_plan_change`).
    pub(super) fn rebuild_if_active(&self, id: &PlaylistId) -> db::DbResult<()> {
        if db::try_kv_get(&self.db, db::AMBIENT_SOURCE)?.as_deref() == Some(id.as_str()) {
            audio::try_rebuild_plan(&self.db, &self.plan)?;
        }
        Ok(())
    }

    /// Sets and reports the status. A DB error is only logged: the status is for display, the
    /// sync itself should not fail because of it.
    pub(super) fn set_status(&self, id: &PlaylistId, status: &str, message: Option<&str>) {
        if let Err(e) = db::try_set_status(&self.db, id.as_str(), status, message) {
            tracing::error!(playlist = %id, status, error = %e, "could not save the sync status");
        }
        self.notify("sync_status");
    }
}

/// Errors that abort a sync (tool errors of single tracks do NOT; they only remove the
/// placeholder concerned).
#[derive(Debug, thiserror::Error)]
pub(super) enum SyncError {
    #[error("database: {0}")]
    Db(#[from] rusqlite::Error),
    #[error("directory: {0}")]
    Io(#[from] std::io::Error),
}

impl SyncError {
    /// Text for the status line in the web UI (without DB internals).
    pub(super) fn user_message(&self) -> String {
        match self {
            SyncError::Db(_) => "internal error (database)".to_string(),
            SyncError::Io(e) => format!("Folder: {e}"),
        }
    }
}

/// Global semaphore with exactly **one** permit: more than one yt-dlp run at a time would be
/// too much for a Pi (CPU, network, SD card). Further syncs **wait** in a queue
/// (`acquire().await`); they are not rejected. Timeouts keep the holding time finite.
static SYNC_SEMAPHORE: std::sync::LazyLock<tokio::sync::Semaphore> =
    std::sync::LazyLock::new(|| tokio::sync::Semaphore::new(1));

/// A single-permit lock that only its owner knows.
#[cfg(test)]
pub(super) fn own_gate() -> &'static tokio::sync::Semaphore {
    Box::leak(Box::new(tokio::sync::Semaphore::new(1)))
}

/// Gets a permit. The semaphore is never closed; if it were, this logs it and skips the work
/// instead of panicking.
pub(super) async fn acquire_permit(
    gate: &'static tokio::sync::Semaphore,
) -> Option<tokio::sync::SemaphorePermit<'static>> {
    match gate.acquire().await {
        Ok(p) => Some(p),
        Err(e) => {
            tracing::error!(error = %e, "sync semaphore closed, download skipped");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// With exactly 1 permit, the second `acquire` only gets through after the first one is
    /// released (a queue, not parallel runs).
    #[tokio::test]
    async fn semaphore_lets_the_second_through_only_after_release() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let ran = Arc::new(AtomicUsize::new(0));
        let permit1 = SYNC_SEMAPHORE.acquire().await.unwrap();

        let ran2 = ran.clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            let _p = SYNC_SEMAPHORE.acquire().await.unwrap();
            ran2.fetch_add(1, Ordering::SeqCst);
            let _ = tx.send(());
        });

        for _ in 0..8 {
            tokio::task::yield_now().await;
        }
        assert_eq!(
            ran.load(Ordering::SeqCst),
            0,
            "second sync ran although the permit was held"
        );

        drop(permit1);
        rx.await.unwrap();
        assert_eq!(ran.load(Ordering::SeqCst), 1);
        task.await.unwrap();
    }
}
