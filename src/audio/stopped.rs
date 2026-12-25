//! The announcement that was last stopped by hand, kept in the database: after a restart during
//! that announcement it must not be heard again. The engine only leaves it in [`AudioStatus`],
//! because it must never wait for the database.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::AudioStatus;
use crate::db::{self, Db};

const KV: &str = "announcement_stopped";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stopped {
    /// When it was due.
    pub epoch: i64,
    pub file: String,
    pub label: String,
    /// When it began.
    pub start: i64,
}

/// Before the engine starts.
pub fn restore(db: &Db, status: &AudioStatus) {
    let Some(raw) = db::kv_get(db, KV) else {
        return;
    };
    match serde_json::from_str(&raw) {
        Ok(stopped) => status.restore_stopped(stopped),
        Err(e) => tracing::error!(error = %e, "the stopped announcement is not readable"),
    }
}

/// Endless task: stores every stop.
pub async fn run(db: Db, status: Arc<AudioStatus>) {
    loop {
        status.stop_noted.notified().await;
        let Some(raw) = status
            .stopped()
            .and_then(|s| serde_json::to_string(&s).ok())
        else {
            continue;
        };
        let db = db.clone();
        // The database is not for the Tokio workers.
        if let Err(e) = tokio::task::spawn_blocking(move || db::kv_set(&db, KV, &raw)).await {
            tracing::error!(error = %e, "cannot store the stopped announcement");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn a_stop_is_there_after_a_restart() {
        let db = db::open_in_memory();
        let status = Arc::new(AudioStatus::default());
        restore(&db, &status);
        assert_eq!(status.stopped(), None);
        let task = tokio::spawn(run(db.clone(), status.clone()));
        let stopped = |label: &str| Stopped {
            epoch: 1_800_000_000,
            file: "adhan.mp3".into(),
            label: label.into(),
            start: 1_800_000_185,
        };
        for label in ["Fajr", "Dhuhr"] {
            status.note_stopped(stopped(label));
            let stored = || {
                let next = AudioStatus::default();
                restore(&db, &next);
                next.stopped()
            };
            let t0 = std::time::Instant::now();
            while stored() != Some(stopped(label)) {
                assert!(t0.elapsed() < Duration::from_secs(10), "{label} not stored");
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }
        task.abort();

        db::kv_set(&db, KV, "damaged");
        let next = AudioStatus::default();
        restore(&db, &next);
        assert_eq!(next.stopped(), None);
    }
}
