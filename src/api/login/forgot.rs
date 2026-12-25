//! `/api/v1/login/forgot` and `/reset`: a new password with a code from the device's own screen. Rules:
//! `src/login/forgot.rs`.

use std::net::SocketAddr;
use std::sync::Arc;

use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};

use super::{blocking, denied, session, WRONG_CODE};
use crate::api::shared::JsonBody;
use crate::error::AppError;
use crate::login::{self, with_cookies, Gate};
use crate::request;

/// Open: whoever forgot the password cannot sign in. The code itself is only on the screen.
pub(super) async fn ask(
    State(g): State<Arc<Gate>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
) -> Result<Response, AppError> {
    match g.forgot(request::client_ip(peer.ip())) {
        Ok(()) => Ok(StatusCode::NO_CONTENT.into_response()),
        Err(d) => denied(d, WRONG_CODE),
    }
}

#[derive(Serialize)]
struct CodeDto {
    /// `null`: nobody asked for one.
    code: Option<String>,
}

/// Only for the device's own screen. The guard lets the signed-in owner through as well; checking again
/// here keeps the code from every other browser.
pub(super) async fn code(
    State(g): State<Arc<Gate>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    h: HeaderMap,
) -> Result<Response, AppError> {
    if !request::own_screen(peer.ip(), &h) {
        return Err(AppError::NotFound(
            "Only shown on the device itself.".into(),
        ));
    }
    let code = g.forgot_code();
    Ok(with_cookies(Json(CodeDto { code }), None))
}

#[derive(Deserialize)]
pub(super) struct ResetReq {
    code: String,
    password: String,
}

pub(super) async fn reset(
    State(g): State<Arc<Gate>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    h: HeaderMap,
    JsonBody(q): JsonBody<ResetReq>,
) -> Result<Response, AppError> {
    let (ip, name) = (request::client_ip(peer.ip()), login::browser_name(&h));
    let got = blocking(g, move |g| {
        g.reset_password(ip, &q.code, &q.password, &name)
    });
    session(got.await, WRONG_CODE)
}
