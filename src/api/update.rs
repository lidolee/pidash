//! Triggers and tracks updates (see `update.rs`). Never takes parameters.

use std::sync::Arc;

use axum::extract::State;
use axum::response::IntoResponse;
use axum::Json;
use serde_json::{json, Value};

use crate::error::AppError;
use crate::i18n;
use crate::update::{self, Paths, Request};
use crate::{db, AppState};

pub(super) fn router() -> axum::Router<Arc<AppState>> {
    use axum::routing::{get, post};
    axum::Router::new()
        .route("/api/v1/update", get(api_status))
        .route("/api/v1/update/check", post(api_check))
        .route("/api/v1/update/install", post(api_install))
        .route("/api/v1/update/system", post(api_system))
}

/// `pidash-update.sh` also reads `blocked` here, without signing in: from the device itself this
/// route is therefore open ([`crate::login::Gate::check`]).
async fn api_status(State(state): State<Arc<AppState>>) -> Json<Value> {
    let blocked = state.plugins.busy_until(&state, update::INSTALL_MARGIN);
    let status = Paths::from_env().status(db::now(), blocked);
    i18n::json(status, &["blocked", "message"])
}

async fn api_check() -> Result<impl IntoResponse, AppError> {
    start(&Paths::from_env(), Request::Check, None)
}

async fn api_install(State(state): State<Arc<AppState>>) -> Result<impl IntoResponse, AppError> {
    install(&state, Request::Install, "update")
}

async fn api_system(State(state): State<Arc<AppState>>) -> Result<impl IntoResponse, AppError> {
    install(&state, Request::System, "system update")
}

fn install(state: &AppState, r: Request, event: &str) -> Result<Json<Value>, AppError> {
    let blocked = state.plugins.busy_until(state, update::INSTALL_MARGIN);
    let res = start(&Paths::from_env(), r, blocked)?;
    db::log_event(&state.db, "manual", "system", event, None, None, "intern");
    Ok(res)
}

fn start(p: &Paths, r: Request, blocked: Option<String>) -> Result<Json<Value>, AppError> {
    if let Some(why) = blocked {
        return Err(AppError::Conflict(why));
    }
    if p.status(db::now(), None).running.is_some() {
        return Err(AppError::Conflict(
            "An update is already in progress.".into(),
        ));
    }
    if !p.request(r)? {
        return Err(AppError::Unavailable(
            "Updates from the browser are not set up on this device.".into(),
        ));
    }
    Ok(Json(json!({ "queued": true })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{far_from_busy, request, TestApp};
    use axum::http::{Method, StatusCode};

    #[test]
    fn never_around_a_prayer_and_never_twice() {
        let dir = tempfile::tempdir().unwrap();
        let p = update::test_paths(dir.path());
        let e = start(&p, Request::Install, Some("prayer".into())).err();
        assert!(matches!(e, Some(AppError::Conflict(m)) if m == "prayer"));
        let e = start(&p, Request::System, Some("prayer".into())).err();
        assert!(matches!(e, Some(AppError::Conflict(_))));
        assert!(start(&p, Request::Install, None).is_ok());
        let e = start(&p, Request::Install, None).err();
        assert!(matches!(e, Some(AppError::Conflict(_))));
        assert!(start(&p, Request::System, None).is_err(), "not two at once");
    }

    #[tokio::test]
    async fn without_the_root_part_503() {
        let app = TestApp::new();
        far_from_busy(&app.state);
        let (s, b) = request(&app.router, Method::GET, "/api/v1/update", None).await;
        assert_eq!((s, &b["supported"]), (StatusCode::OK, &json!(false)));
        for path in ["/api/v1/update/check", "/api/v1/update/system"] {
            let (s, b) = request(&app.router, Method::POST, path, None).await;
            assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE, "{path}: {b}");
        }
    }
}
