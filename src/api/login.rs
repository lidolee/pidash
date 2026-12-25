//! `/api/v1/login…`: first account, sign-in, password, signed-in browsers, screens and API keys
//! (these only to list and remove). Rules and storage: [`crate::login`].

mod forgot;

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{ConnectInfo, Extension, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};

use super::shared::JsonBody;
use crate::db;
use crate::error::{coded_response, AppError};
use crate::i18n;
use crate::login::{
    self, with_cookies, Caller, Client, Denied, Gate, Kind, State as Account, Visitor,
};
use crate::qr;
use crate::request;

/// Has its own state ([`Gate`]) so that the guard and the handlers share the same one.
pub(crate) fn router<S>(gate: Arc<Gate>) -> axum::Router<S> {
    use axum::routing::{delete, get, post};
    axum::Router::new()
        .route("/api/v1/login", get(status).post(sign_in))
        .route("/api/v1/login/setup", post(setup))
        .route("/api/v1/login/setup-code", get(setup_code))
        .route("/api/v1/login/password", post(change_password))
        .route("/api/v1/login/forgot", get(forgot::code).post(forgot::ask))
        .route("/api/v1/login/reset", post(forgot::reset))
        .route("/api/v1/login/confirm", post(confirm))
        .route("/api/v1/login/logout", post(logout))
        .route("/api/v1/login/clients", get(clients))
        .route("/api/v1/login/clients/{id}", delete(remove).post(keep))
        .route("/api/v1/login/screen", get(screen).post(new_screen))
        .route("/api/v1/login/screen/frame", post(frame))
        .route("/api/v1/login/screens", get(waiting).post(add_screen))
        .with_state(gate)
}

fn too_many() -> Response {
    coded_response(
        StatusCode::TOO_MANY_REQUESTS,
        "too_many_requests",
        "Too many attempts. Wait 15 minutes and try again.",
    )
}

const WRONG_CODE: &str = "This code is wrong or no longer valid. Look at the device again.";

/// The exact reason is only in the log: anyone in the home network can see this response.
const LOCKED: &str = "PiDash cannot read its account, so it stays locked. If this does not go \
    away by itself, run `sudo pidash login-reset` on the device.";

#[derive(Serialize)]
struct StatusDto {
    /// No account yet? Then [`setup`] creates it.
    setup: bool,
    /// New device: after the account, the setup assistant goes through all steps (`/start`).
    first_start: bool,
    /// Is THIS browser signed in as the owner?
    signed_in: bool,
    /// Only for signed-in callers.
    username: Option<String>,
    /// Why nobody can sign in (a complete sentence).
    problem: Option<&'static str>,
}

/// Open: every page may know whether it has to go to the sign-in page.
async fn status(
    State(g): State<Arc<Gate>>,
    Extension(v): Extension<Visitor>,
) -> Json<serde_json::Value> {
    let signed_in = matches!(v.caller, Caller::Device(_));
    let state = g.state();
    let status = StatusDto {
        setup: matches!(state, Account::Setup { .. }),
        first_start: g.first_start(),
        signed_in,
        username: g.user().filter(|_| signed_in),
        problem: (state == Account::Locked).then_some(LOCKED),
    };
    i18n::json(status, &["problem"])
}

/// Hashes away from the other requests, at most as many at once as `hashing` allows.
async fn blocking<T: Send + 'static>(
    g: Arc<Gate>,
    f: impl FnOnce(&Gate) -> Result<T, Denied> + Send + 'static,
) -> Result<T, Denied> {
    let busy = || AppError::Unavailable("PiDash is busy. Please try again.".into());
    let wait = tokio::time::timeout(Duration::from_secs(5), g.hashing.clone().acquire_owned());
    let Ok(Ok(permit)) = wait.await else {
        return Err(busy().into());
    };
    let done = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        f(&g)
    });
    done.await
        .map_err(|e| AppError::Internal(format!("password: {e}")))?
}

/// `wrong`: the sentence for wrong credentials. It never says which part was wrong.
fn denied(d: Denied, wrong: &str) -> Result<Response, AppError> {
    match d {
        Denied::Later => Ok(too_many()),
        Denied::Wrong => Ok(coded_response(StatusCode::FORBIDDEN, "wrong_login", wrong)),
        Denied::Error(e) => Err(e),
    }
}

/// Signed in: the cookie with the session secret.
fn session(got: Result<String, Denied>, wrong: &str) -> Result<Response, AppError> {
    match got {
        Ok(secret) => Ok(with_cookies(
            StatusCode::NO_CONTENT,
            login::session_cookie(&secret),
        )),
        Err(d) => denied(d, wrong),
    }
}

#[derive(Deserialize)]
struct SignInReq {
    username: String,
    password: String,
}

async fn sign_in(
    State(g): State<Arc<Gate>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    h: HeaderMap,
    JsonBody(q): JsonBody<SignInReq>,
) -> Result<Response, AppError> {
    let ip = request::client_ip(peer.ip());
    let (old, name) = (g.known(&h), login::browser_name(&h));
    let got = blocking(g, move |g| {
        g.sign_in(ip, (&q.username, &q.password), old, &name)
    });
    session(got.await, "Wrong username or password.")
}

#[derive(Deserialize)]
struct SetupReq {
    /// From the screen on the device or from `pidash setup-code`.
    code: String,
    username: String,
    password: String,
}

/// Creates the first account.
async fn setup(
    State(g): State<Arc<Gate>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    h: HeaderMap,
    JsonBody(q): JsonBody<SetupReq>,
) -> Result<Response, AppError> {
    let (ip, name) = (request::client_ip(peer.ip()), login::browser_name(&h));
    // The same choice as for the page the account is created on.
    let lang = i18n::language("", &h);
    let got = blocking(g, move |g| {
        g.create(ip, &q.code, (&q.username, &q.password), &name, lang)
    });
    session(got.await, WRONG_CODE)
}

#[derive(Serialize)]
struct SetupCodeDto {
    code: String,
    /// Opens the page with the code filled in; missing without an address in the home network.
    url: Option<String>,
    qr: Option<qr::Drawing>,
    /// Without a network no phone gets here: the screen says what to do instead.
    offline: Option<crate::offline::Offline>,
}

/// The code comes after `#`, so the browser does not send it and it ends up in no log. The
/// address is numeric because not every phone resolves `pidash.local`.
fn setup_url(address: Ipv4Addr, port: u16, code: &str) -> String {
    let port = if port == 80 {
        String::new()
    } else {
        format!(":{port}")
    };
    format!("http://{address}{port}/login#code={code}")
}

/// Only for the device itself. The guard already turns everyone else away; checking again here
/// ensures that a mistake there does not hand the code to the network.
async fn setup_code(
    State(g): State<Arc<Gate>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    h: HeaderMap,
) -> Result<Response, AppError> {
    if !request::shown_on_this_device(peer.ip(), &h) {
        return Err(AppError::NotFound(
            "Only shown on the device itself.".into(),
        ));
    }
    let none = "There is no setup code, because this PiDash already has an account. \
                `sudo pidash login-reset` removes it.";
    let code = g.setup_code()?;
    let code = code.ok_or_else(|| AppError::Conflict(none.into()))?;
    let port = crate::env_config::global().port();
    let address = crate::network::own_address().await;
    let url = address.map(|a| setup_url(a, port, &code));
    let answer = SetupCodeDto {
        qr: url.as_deref().and_then(qr::drawing),
        offline: address.map_or_else(crate::offline::now, |_| None),
        code,
        url,
    };
    Ok(with_cookies(Json(answer), None))
}

/// The owner's session; the guard lets nothing else through.
fn own_session(v: &Visitor) -> Result<u32, AppError> {
    match v.caller {
        Caller::Device(id) => Ok(id),
        _ => Err(AppError::NotFound("Nobody is signed in.".into())),
    }
}

const WRONG_PASSWORD: &str = "Wrong password.";

#[derive(Deserialize)]
struct PasswordReq {
    current: String,
    new: String,
}

async fn change_password(
    State(g): State<Arc<Gate>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Extension(v): Extension<Visitor>,
    h: HeaderMap,
    JsonBody(q): JsonBody<PasswordReq>,
) -> Result<Response, AppError> {
    let (ip, id) = (request::client_ip(peer.ip()), own_session(&v)?);
    let name = login::browser_name(&h);
    let got = blocking(g, move |g| {
        g.change_password(ip, id, (&q.current, &q.new), &name)
    });
    session(got.await, WRONG_PASSWORD)
}

#[derive(Deserialize)]
struct ConfirmReq {
    password: String,
}

/// Before something sensitive: is this really the owner? The answer to `reauth_required`.
async fn confirm(
    State(g): State<Arc<Gate>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Extension(v): Extension<Visitor>,
    JsonBody(q): JsonBody<ConfirmReq>,
) -> Result<Response, AppError> {
    let (ip, id) = (request::client_ip(peer.ip()), own_session(&v)?);
    match blocking(g, move |g| g.confirm(ip, id, &q.password)).await {
        Ok(()) => Ok(StatusCode::NO_CONTENT.into_response()),
        Err(d) => denied(d, WRONG_PASSWORD),
    }
}

async fn logout(
    State(g): State<Arc<Gate>>,
    Extension(v): Extension<Visitor>,
) -> Result<Response, AppError> {
    if let Caller::Device(id) = v.caller {
        g.remove(id)?;
    }
    Ok(with_cookies(StatusCode::NO_CONTENT, login::no_session()))
}

#[derive(Serialize)]
struct ClientDto {
    id: u32,
    kind: Kind,
    name: String,
    created: i64,
    last_used: i64,
    /// The device making this request.
    current: bool,
    /// A key from before the account existed: only valid once the owner keeps it.
    undecided: bool,
}

#[derive(Serialize)]
struct ClientsDto {
    clients: Vec<ClientDto>,
}

async fn clients(State(g): State<Arc<Gate>>, Extension(v): Extension<Visitor>) -> Json<ClientsDto> {
    let dto = |c: Client| ClientDto {
        current: v.caller.id() == Some(c.id),
        id: c.id,
        kind: c.kind,
        name: c.name,
        created: c.created,
        last_used: c.last_used,
        undecided: c.undecided,
    };
    Json(ClientsDto {
        clients: g.clients().into_iter().map(dto).collect(),
    })
}

async fn keep(State(g): State<Arc<Gate>>, Path(id): Path<u32>) -> Result<StatusCode, AppError> {
    g.keep(id)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn remove(
    State(g): State<Arc<Gate>>,
    Extension(v): Extension<Visitor>,
    Path(id): Path<u32>,
) -> Result<Response, AppError> {
    g.remove(id)?;
    // Removed its own browser: that cookie is worthless now.
    let own = v.caller.id() == Some(id);
    let gone = own.then(login::no_session).flatten();
    Ok(with_cookies(StatusCode::NO_CONTENT, gone))
}

// ------------------------------ Screens ------------------------------

#[derive(Serialize)]
struct CodeDto {
    code: String,
    /// Unix seconds.
    expires: i64,
}

/// A browser without a sign-in wants to become a screen.
async fn new_screen(
    State(g): State<Arc<Gate>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    h: HeaderMap,
) -> Result<Response, AppError> {
    let (code, ttl, cookie) = g.screen_begin(request::client_ip(peer.ip()))?;
    if request::own_screen(peer.ip(), &h) {
        g.pair_own_screen(&code);
    }
    let expires = db::now() + ttl.as_secs() as i64;
    Ok(with_cookies(Json(CodeDto { code, expires }), cookie))
}

#[derive(Serialize)]
struct ScreenDto {
    /// `waiting`, `ok` or `expired`.
    state: &'static str,
}

async fn screen(
    State(g): State<Arc<Gate>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    h: HeaderMap,
) -> Response {
    let (state, cookie) = g.screen_state(request::client_ip(peer.ip()), &h);
    with_cookies(Json(ScreenDto { state }), cookie)
}

#[derive(Serialize)]
struct FrameDto {
    /// `null`: before the first account the frame does not need one.
    token: Option<String>,
}

/// For the browser extension on the wall display, extensions/sunrise-tv ([`Gate::frame_token`]). In a
/// response body the token shows up in no URL, no log and no browser history.
async fn frame(State(g): State<Arc<Gate>>, Extension(v): Extension<Visitor>) -> Json<FrameDto> {
    let token = v.caller.id().and_then(|id| g.frame_token(id));
    Json(FrameDto { token })
}

#[derive(Serialize)]
struct WaitingDto {
    waiting: usize,
}

/// For the setup assistant: is a screen already showing its code?
async fn waiting(State(g): State<Arc<Gate>>) -> Json<WaitingDto> {
    Json(WaitingDto {
        waiting: g.screens_waiting(),
    })
}

#[derive(Deserialize)]
struct ScreenReq {
    code: String,
    #[serde(default)]
    name: String,
}

async fn add_screen(
    State(g): State<Arc<Gate>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    JsonBody(q): JsonBody<ScreenReq>,
) -> Result<Response, AppError> {
    let ip = request::client_ip(peer.ip());
    Ok(match g.screen_confirm(ip, &q.code, &q.name)? {
        true => StatusCode::NO_CONTENT.into_response(),
        false => too_many(),
    })
}
