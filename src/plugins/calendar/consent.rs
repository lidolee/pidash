//! `/login/google/…`: the browser's way to Google and back, for consent to read the calendar. It
//! goes through the page in `relay/` ([`crate::login::flow`]). It never grants access to PiDash:
//! only a signed-in user can begin and complete it.

use std::net::SocketAddr;
use std::sync::Arc;

use axum::extract::{ConnectInfo, Extension, Query, State};
use axum::http::{header, HeaderMap};
use axum::response::{Html, IntoResponse, Redirect, Response};
use serde::Deserialize;

use super::{google, Ctx};
use crate::error::AppError;
use crate::google::Google;
use crate::login::flow::Flows;
use crate::login::{with_cookies, Caller, Visitor};
use crate::web::HostAllow;
use crate::{request, start};

pub(super) fn router() -> axum::Router<Ctx> {
    use axum::routing::get;
    axum::Router::new()
        .route("/login/google/calendar", get(calendar))
        .route("/login/google/callback", get(callback))
}

/// Back to where it started (assistant or settings), with the result: `connected`, `denied`,
/// `expired`, `google`, `not_allowed` or `setup`.
fn result(s: &Ctx, what: &str) -> String {
    let page = match start::at_calendar(&s.db) {
        true => "/start",
        false => "/settings/calendars",
    };
    format!("{page}?calendar={what}")
}

/// Asks Google for read access to the calendar (signed in only, checked by the guard).
async fn calendar(
    State(s): State<Ctx>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Extension(v): Extension<Visitor>,
    Extension(us): Extension<Arc<HostAllow>>,
    h: HeaderMap,
) -> Result<Response, AppError> {
    let Caller::Device(session) = v.caller else {
        return Ok(Redirect::to("/login").into_response());
    };
    let failed = || Ok(Redirect::to(&result(&s, "setup")).into_response());
    let (Some(client), Some(flows)) = (v.gate.google.client(), &v.gate.flows) else {
        return failed();
    };
    let host = h.get(header::HOST).and_then(|h| h.to_str().ok());
    let host = host.unwrap_or("").to_ascii_lowercase();
    let plain = |c: char| c.is_ascii_alphanumeric() || ".-:[]".contains(c);
    // The code will be sent to this address: it must be this device, not that of someone who
    // puts their own address into the `Host` header.
    if !host.chars().all(plain) || !us.is_us(&host) {
        tracing::warn!(%host, "Calendar requested under an address that is not this device");
        return failed();
    }
    let ip = request::client_ip(peer.ip());
    let (flow, cookie) = flows.begin(client, ip, session, &host)?;
    let url = flow.url(client);
    Ok(with_cookies(Redirect::to(&url), cookie))
}

#[derive(Deserialize)]
struct CallbackReq {
    #[serde(default)]
    state: String,
    code: Option<String>,
    error: Option<String>,
    iss: Option<String>,
}

async fn callback(
    State(s): State<Ctx>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Extension(v): Extension<Visitor>,
    Query(q): Query<CallbackReq>,
    h: HeaderMap,
) -> Result<Response, AppError> {
    let g = v.gate;
    let ip = request::client_ip(peer.ip());
    // The flow is over.
    let done = |what: &str| with_cookies(back(&s, what), Flows::over());
    let (Some(client), Some(flows)) = (g.google.client(), &g.flows) else {
        return Ok(done("setup"));
    };
    let Some(flow) = flows.finish(&h, client, ip, &q.state) else {
        // A forged return does not cancel the real one: the cookie stays.
        return Ok(with_cookies(back(&s, "expired"), None));
    };
    let code = match (q.code, q.error) {
        (Some(code), None) if Google::issuer_ok(q.iss.as_deref()) => code,
        // "Cancel" at Google.
        _ => return Ok(done("google")),
    };
    // Signed out in the meantime: nobody is asking for this any more.
    if !g.is_signed_in(flow.session) {
        return Ok(done("not_allowed"));
    }
    let (verifier, nonce) = (flow.verifier(), flow.nonce());
    let (sub, tokens) = match g.google.redeem(client, &code, &verifier, &nonce).await {
        Ok(got) => got,
        Err(e) => {
            tracing::warn!(error = %e, "Could not connect to Google");
            return Ok(done("google"));
        }
    };
    let Some(refresh) = tokens.calendar() else {
        return Ok(done("denied"));
    };
    // Google took a while, so check again.
    if !g.is_signed_in(flow.session) {
        return Ok(done("not_allowed"));
    }
    google::connect(&s, client.id.clone(), sub, refresh)?;
    g.log("calendar connected", "Google");
    Ok(done("connected"))
}

/// On to [`result`]. Not a redirect: to the browser that would still be part of the navigation
/// from the foreign site, and the cookie (`SameSite=Strict`) would not be sent.
fn back(s: &Ctx, what: &str) -> Html<String> {
    let to = result(s, what);
    Html(format!(
        "<!doctype html><meta charset=utf-8><meta http-equiv=refresh content=\"0;url={to}\">\
         <title>PiDash</title><a href=\"{to}\">Continue</a>"
    ))
}
