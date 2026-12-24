//! Central application error [`AppError`].
//!
//! It is created from database, I/O and process errors with `?` and turns itself into an
//! HTTP response, which makes propagating an error easier than swallowing it.
//!
//! **Public contract:** the error envelope is `{"error":{"message":"…"}}` as
//! `application/json`; known messages also carry `code` and `values` for the UI
//! ([`crate::i18n`]). [`error_response`] and [`coded_response`] build it.
//!
//! **No internal details to the outside:** `Internal` always returns the generic
//! [`INTERNAL_MESSAGE`]; the details only go to the log (`tracing::error!`). This includes
//! database and I/O errors converted with `From`.

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;

use crate::i18n;
use crate::process::ProcError;

/// Generic message for internal errors (details only in the log).
pub const INTERNAL_MESSAGE: &str = "internal error";

/// Application error with a fixed status code per variant.
///
/// The `String` in `BadRequest`/`NotFound`/`Conflict`/`Unavailable` is the message **sent to
/// the client** (in English). The one in `Internal` is a **log detail** and never leaves the
/// process.
#[derive(Debug, thiserror::Error)]
pub enum AppError {
    /// 400: invalid input.
    #[error("{0}")]
    BadRequest(String),
    /// 404: unknown resource.
    #[error("{0}")]
    NotFound(String),
    /// 409: the state does not allow the action (already exists, already running, …).
    #[error("{0}")]
    Conflict(String),
    /// 503: a required service or tool is unavailable (snapserver, yt-dlp, …).
    #[error("{0}")]
    Unavailable(String),
    /// 500: error in the broker itself. Holds a log detail, never text for the client.
    #[error("internal error: {0}")]
    Internal(String),
    /// 500: error in the broker whose text the client may and should see (e.g. "Could not
    /// save settings: …"). The settings page shows `error.message` in a toast, where the
    /// operator needs the cause (read-only /boot/firmware, missing permissions). Only for
    /// messages without secrets; everything else stays `Internal`.
    #[error("{0}")]
    ServerError(String),
    /// With a code and values, from which the UI builds the sentence in its language.
    #[error("{message}")]
    Coded {
        status: StatusCode,
        code: &'static str,
        values: serde_json::Value,
        /// In English, for all other clients.
        message: String,
    },
}

impl AppError {
    /// [`AppError::Coded`] without values.
    pub fn coded(status: StatusCode, code: &'static str, message: &str) -> Self {
        AppError::Coded {
            status,
            code,
            values: json!({}),
            message: message.into(),
        }
    }

    /// HTTP status of this error.
    pub fn status(&self) -> StatusCode {
        match self {
            AppError::BadRequest(_) => StatusCode::BAD_REQUEST,
            AppError::NotFound(_) => StatusCode::NOT_FOUND,
            AppError::Conflict(_) => StatusCode::CONFLICT,
            AppError::Unavailable(_) => StatusCode::SERVICE_UNAVAILABLE,
            AppError::Internal(_) | AppError::ServerError(_) => StatusCode::INTERNAL_SERVER_ERROR,
            AppError::Coded { status, .. } => *status,
        }
    }

    /// The message the client sees (generic for `Internal`).
    pub fn public_message(&self) -> &str {
        match self {
            AppError::BadRequest(m)
            | AppError::NotFound(m)
            | AppError::Conflict(m)
            | AppError::Unavailable(m)
            | AppError::ServerError(m) => m,
            AppError::Coded { message, .. } => message,
            AppError::Internal(_) => INTERNAL_MESSAGE,
        }
    }
}

/// The error envelope of the API: `{"error":{"message":…}}` as `application/json` with the
/// given status.
pub fn error_response(status: StatusCode, message: &str) -> Response {
    let mut error = json!({ "message": message });
    if let Some(found) = i18n::find(message) {
        error["code"] = found["code"].clone();
        error["values"] = found["values"].clone();
    }
    (status, Json(json!({ "error": error }))).into_response()
}

/// Like [`error_response`], with a fixed `code` for clients that react to the case. If the code
/// covers several messages, `text` identifies this particular one.
pub fn coded_response(status: StatusCode, code: &str, message: &str) -> Response {
    let mut error = json!({ "code": code, "message": message });
    if let Some(found) = i18n::find(message) {
        error["text"] = found["code"].clone();
        error["values"] = found["values"].clone();
    }
    (status, Json(json!({ "error": error }))).into_response()
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        if let AppError::Internal(detail) = &self {
            tracing::error!(detail = %detail, "internal error in API response");
        }
        if let AppError::Coded {
            status,
            code,
            values,
            message,
        } = self
        {
            let error = json!({ "code": code, "values": values, "message": message });
            return (status, Json(json!({ "error": error }))).into_response();
        }
        error_response(self.status(), self.public_message())
    }
}

impl From<rusqlite::Error> for AppError {
    fn from(e: rusqlite::Error) -> Self {
        AppError::Internal(format!("database: {e}"))
    }
}

impl From<std::io::Error> for AppError {
    fn from(e: std::io::Error) -> Self {
        AppError::Internal(format!("I/O: {e}"))
    }
}

/// External tools: failure to start, timeout and exit errors mean "required service not
/// available" (503). Only the program name goes to the client, because `stderr_tail` may
/// contain paths or URLs; the full detail is logged here. Pipe I/O errors are a problem of
/// the broker (500).
impl From<ProcError> for AppError {
    fn from(e: ProcError) -> Self {
        match e {
            ProcError::Io { .. } => AppError::Internal(e.to_string()),
            ProcError::Spawn { .. } | ProcError::Timeout { .. } | ProcError::NonZeroExit { .. } => {
                tracing::warn!(error = %e, "external tool failed");
                AppError::Unavailable(format!("{} not available", e.program()))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;
    use std::time::Duration;

    async fn body_json(resp: Response) -> serde_json::Value {
        let bytes = to_bytes(resp.into_body(), 64 * 1024).await.unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn status_codes_and_envelope() {
        let cases = [
            (
                AppError::BadRequest("name is required".into()),
                400,
                "name is required",
            ),
            (
                AppError::NotFound("unknown playlist".into()),
                404,
                "unknown playlist",
            ),
            (
                AppError::Conflict("already exists".into()),
                409,
                "already exists",
            ),
            (
                AppError::Unavailable("snapserver".into()),
                503,
                "snapserver",
            ),
        ];
        for (err, status, msg) in cases {
            let resp = err.into_response();
            assert_eq!(resp.status().as_u16(), status);
            assert_eq!(
                resp.headers()
                    .get(axum::http::header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok()),
                Some("application/json")
            );
            assert_eq!(body_json(resp).await["error"]["message"], msg);
        }
    }

    #[tokio::test]
    async fn internal_reveals_no_details() {
        let resp = AppError::Internal("SELECT broken: /data/broker.db".into()).into_response();
        assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(
            body_json(resp).await,
            json!({ "error": { "code": "internal", "message": INTERNAL_MESSAGE, "values": {} } })
        );
    }

    #[tokio::test]
    async fn server_error_shows_its_text_with_500() {
        let resp = AppError::ServerError("Cannot store X: broken".into()).into_response();
        assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(
            body_json(resp).await,
            json!({ "error": { "message": "Cannot store X: broken" } })
        );
    }

    #[test]
    fn from_rusqlite_and_io_are_internal() {
        let db: AppError = rusqlite::Error::QueryReturnedNoRows.into();
        assert!(matches!(db, AppError::Internal(_)));
        let io: AppError = std::io::Error::other("disk full").into();
        assert!(matches!(io, AppError::Internal(_)));
    }

    #[test]
    fn from_proc_error() {
        let t: AppError = ProcError::Timeout {
            program: "yt-dlp".into(),
            after: Duration::from_secs(1),
        }
        .into();
        assert_eq!(t.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(t.public_message(), "yt-dlp not available");

        let n: AppError = ProcError::NonZeroExit {
            program: "curl".into(),
            code: Some(22),
            stderr_tail: "https://secret.example/ical?token=x".into(),
        }
        .into();
        // stderr (may contain secrets) is not exposed.
        assert_eq!(n.public_message(), "curl not available");

        let io: AppError = ProcError::Io {
            program: "ffmpeg".into(),
            source: std::io::Error::other("pipe"),
        }
        .into();
        assert_eq!(io.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }
}
