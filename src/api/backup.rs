//! Download, check and restore the backup file.
//!
//! **Needs protection (login):** `GET …/download` and `GET …/safety-copy` return the history
//! and private calendar addresses, and the POST routes replace everything.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;

use crate::backup::bundle::{self, BundleError, Places, Summary};
use crate::backup::{self, bundle_name};
use crate::error::AppError;
use crate::i18n;
use crate::{db, files, update, AppState};

use super::shared::{restart, BUSY};

pub(super) fn router() -> axum::Router<Arc<AppState>> {
    use axum::routing::{get, post};
    axum::Router::new()
        .route("/api/v1/backup", get(api_state))
        .route("/api/v1/backup/download", get(api_download))
        .route("/api/v1/backup/safety-copy", get(api_safety_copy))
        .route("/api/v1/backup/check", post(api_check))
        .route("/api/v1/backup/restore", post(api_restore))
        .layer(DefaultBodyLimit::max(bundle::MAX_BYTES))
}

impl From<BundleError> for AppError {
    fn from(e: BundleError) -> Self {
        match e {
            BundleError::Rejected(m) => AppError::BadRequest(m),
            e => {
                tracing::error!(error = %e, "Backup failed");
                AppError::ServerError(
                    "The backup could not be processed on the device. Is the disk full?".into(),
                )
            }
        }
    }
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, AppError> + Send + 'static,
) -> Result<T, AppError> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| AppError::Internal(format!("backup: {e}")))?
}

async fn api_state() -> Result<impl IntoResponse, AppError> {
    let env = crate::env_config::global();
    blocking(move || {
        let dir = backup::backup_dir();
        let daily = backup::list(&dir).unwrap_or_default();
        let copy = env
            .backup_copy_dir()
            .map(|dir| json!({ "dir": dir.display().to_string(), "last": backup::copy_state() }));
        let state = json!({
            "daily_count": daily.len(),
            "daily_latest": daily.first().and_then(|p| modified(p)),
            "copy": copy,
            "safety_copy": backup::latest_safety_copy(&dir).and_then(|p| modified(&p)),
            "last_restore": bundle::last_outcome(&Places::from_env()),
        });
        Ok(i18n::json(state, &["message"]))
    })
    .await
}

fn modified(p: &Path) -> Option<u64> {
    let t = std::fs::metadata(p).ok()?.modified().ok()?;
    Some(t.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs())
}

fn attachment(name: &str, bytes: Vec<u8>) -> Response {
    (
        [
            (header::CONTENT_TYPE, "application/octet-stream".to_string()),
            (header::CACHE_CONTROL, "no-store".to_string()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{name}\""),
            ),
        ],
        bytes,
    )
        .into_response()
}

/// Without a real database (temporary in-memory operation) a backup would be empty.
fn need_real_db(state: &AppState) -> Result<(), AppError> {
    if backup::in_memory(&state.db) {
        return Err(AppError::Unavailable(
            "The database is not available right now, so backups do not work.".into(),
        ));
    }
    Ok(())
}

async fn api_download(State(state): State<Arc<AppState>>) -> Result<Response, AppError> {
    need_real_db(&state)?;
    let busy = BUSY.lock().await;
    let bytes = blocking(move || {
        // Hold it in the task: if the browser disconnects, the snapshot is still running.
        let _busy = busy;
        let places = Places::from_env();
        let settings = state.settings.read().clone();
        let file = files::sibling(&places.db, ".download");
        let bytes = bundle::create(&state.db, &settings, &places.calendars, &file, db::now())
            .and_then(|()| Ok(std::fs::read(&file)?));
        let _ = db::remove_db_files(&file);
        Ok(bytes?)
    })
    .await?;
    let name = bundle_name(chrono::Local::now().date_naive());
    Ok(attachment(&name, bytes))
}

/// The state right before the last restore.
async fn api_safety_copy() -> Result<Response, AppError> {
    let (name, bytes) = blocking(|| {
        let path = backup::latest_safety_copy(&backup::backup_dir())
            .ok_or_else(|| AppError::NotFound("There is no safety copy.".into()))?;
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        Ok((name.into_owned(), std::fs::read(&path)?))
    })
    .await?;
    Ok(attachment(&name, bytes))
}

/// The uploaded file; errors (too large, interrupted) use the common envelope.
fn upload(body: Result<Bytes, BytesRejection>) -> Result<Bytes, AppError> {
    body.map_err(|e| {
        let text = if e.status() == StatusCode::PAYLOAD_TOO_LARGE {
            "The file is too large to be a PiDash backup."
        } else {
            "The upload was interrupted. Please try again."
        };
        AppError::BadRequest(text.into())
    })
}

/// Checks the file without changing anything and returns what it contains.
async fn api_check(body: Result<Bytes, BytesRejection>) -> Result<Json<Summary>, AppError> {
    let bytes = upload(body)?;
    let busy = BUSY.lock().await;
    blocking(move || {
        let _busy = busy;
        let checked = bundle::check(&bytes, &Places::from_env())?;
        let summary = checked.summary.clone();
        checked.discard();
        Ok(Json(summary))
    })
    .await
}

async fn api_restore(
    State(state): State<Arc<AppState>>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<serde_json::Value>, AppError> {
    let bytes = upload(body)?;
    // A task of its own: when the 20 s limit aborts the request, the restore and its restart
    // still run to completion.
    tokio::spawn(async move {
        let busy = BUSY.lock().await;
        let dir = backup::backup_dir();
        let summary = restore(&state, bytes, Places::from_env(), &dir).await?;
        restart(
            &state,
            busy,
            "apply the backup",
            tokio::time::sleep(Duration::from_millis(500)),
        );
        Ok(Json(json!({ "restarting": true, "restored": summary })))
    })
    .await
    .unwrap_or_else(|e| Err(AppError::Internal(format!("restore: {e}"))))
}

/// Check, safety copy, release. It takes effect on restart.
async fn restore(
    state: &Arc<AppState>,
    bytes: Bytes,
    places: Places,
    backups: &Path,
) -> Result<Summary, AppError> {
    need_real_db(state)?;
    if let Some(why) = state.plugins.busy_until(state, update::RESTART_MARGIN) {
        return Err(AppError::Conflict(why));
    }
    let (state, backups) = (state.clone(), backups.to_path_buf());
    blocking(move || {
        let checked = bundle::check(&bytes, &places)?;
        let settings = state.settings.read().clone();
        backup::safety_copy(&state.db, &settings, &places.calendars, &backups)?;
        let summary = checked.summary.clone();
        checked.commit(&state.db, &places)?;
        Ok(summary)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{build_request, far_from_busy, request, send, test_state, TestApp};
    use axum::body::Body;
    use axum::http::Method;

    fn places(dir: &Path) -> Places {
        Places {
            db: dir.join("broker.db"),
            config: dir.join("pidash.toml"),
            calendars: dir.join("calendars.txt"),
            work: dir.join("work"),
        }
    }

    /// State with a database file and one playlist.
    fn state_with_file(dir: &Path) -> Arc<AppState> {
        let (mut state, _rx) = test_state();
        let conn = db::open_fresh(&dir.join("broker.db")).unwrap();
        Arc::get_mut(&mut state).unwrap().db = Arc::new(parking_lot::Mutex::new(conn));
        db::try_insert_playlist(&state.db, "jazz", "Jazz", "").unwrap();
        state
    }

    fn bundle_of(state: &AppState, dir: &Path) -> Bytes {
        let f = dir.join("x.pidash-backup");
        let s = state.settings.read().clone();
        bundle::create(&state.db, &s, &dir.join("calendars.txt"), &f, 5).unwrap();
        std::fs::read(f).unwrap().into()
    }

    #[tokio::test]
    async fn restore_makes_a_safety_copy_first() {
        let dir = tempfile::tempdir().unwrap();
        let (state, p) = (state_with_file(dir.path()), places(dir.path()));
        far_from_busy(&state);
        let backups = dir.path().join("backup");
        let bytes = bundle_of(&state, dir.path());
        db::try_insert_playlist(&state.db, "new", "New", "").unwrap();

        let sum = restore(&state, bytes, p.clone(), &backups).await.unwrap();
        assert_eq!((sum.playlists, sum.created_at), (1, 5));
        assert!(p.work.join("ready/broker.db").exists(), "released");
        // The safety copy holds the previous state and can itself be restored.
        let safety = backup::latest_safety_copy(&backups).unwrap();
        let c = bundle::check(&std::fs::read(safety).unwrap(), &p).unwrap();
        assert_eq!(c.summary.playlists, 2);
    }

    #[tokio::test]
    async fn rejected_file_or_prayer_releases_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let (state, p) = (state_with_file(dir.path()), places(dir.path()));
        far_from_busy(&state);
        let backups = dir.path().join("backup");
        let bytes = bundle_of(&state, dir.path());
        let broken = bytes.slice(..bytes.len() - 5000);
        let e = restore(&state, broken, p.clone(), &backups).await;
        assert!(matches!(e, Err(AppError::BadRequest(_))), "{e:?}");
        state.now_playing.write().event = Some("Fajr".into());
        let e = restore(&state, bytes, p.clone(), &backups).await;
        assert!(matches!(e, Err(AppError::Conflict(_))), "{e:?}");
        assert!(!p.work.join("ready").exists() && !backups.exists());
    }

    #[tokio::test]
    async fn errors_use_the_envelope() {
        let app = TestApp::new();
        let post = |uri: &'static str, body: Vec<u8>| {
            let mut req = build_request(Method::POST, uri, None);
            *req.body_mut() = Body::from(body);
            let router = app.router.clone();
            async move { send(&router, req).await }
        };
        let r = post("/api/v1/backup/check", b"PK\x03\x04".to_vec()).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST);
        assert_eq!(
            r.body["error"]["message"],
            "This is not a PiDash backup file."
        );
        for uri in ["/api/v1/backup/check", "/api/v1/backup/restore"] {
            let r = post(uri, vec![b'x'; bundle::MAX_BYTES + 1]).await;
            assert_eq!(r.status, StatusCode::BAD_REQUEST, "{uri}");
            let m = r.body["error"]["message"].as_str().unwrap();
            assert!(m.contains("too large"), "{m}");
        }
        // Temporary in-memory database: never hand out an empty "backup".
        let (s, _) = request(&app.router, Method::GET, "/api/v1/backup/download", None).await;
        assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE);
    }
}
