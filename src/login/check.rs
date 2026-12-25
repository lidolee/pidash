//! The decision about every request, in one place: [`Gate::check`], from top to bottom. It applies the
//! table in [`super::rules`] to whom [`super::credentials`] recognizes. Below it are the answers to those
//! who are turned away.

use std::net::{IpAddr, SocketAddr};

use axum::extract::{ConnectInfo, Request};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};

use super::cookies::{cookies, COOKIE};
use super::credentials::{Caller, Pass};
use super::rules::{
    for_screens, is_control_page, is_open, is_page, is_read, needs_fresh, people_only, FORGOT,
    SCREENS, SETUP_CODE, UPDATE,
};
use super::secret::hash;
use super::stored::State;
use super::Gate;
use crate::error::coded_response;
use crate::request;

impl Gate {
    /// May the request pass?
    pub(crate) fn check(&self, req: &Request) -> Result<Pass, Box<Response>> {
        let (m, path, headers) = (req.method(), req.uri().path(), req.headers());
        let peer = req.extensions().get::<ConnectInfo<SocketAddr>>();
        // Without a known peer the strictest rules apply.
        let peer = peer.map_or(IpAddr::from([0, 0, 0, 0]), |p| p.0.ip());
        let ip = request::client_ip(peer);
        let reads = is_read(m);
        let page = reads && is_page(path);
        let key = self.bearer(headers);
        let screen = || self.frame(ip, headers);
        let browser = || self.browser(ip, headers).or_else(screen);
        let nobody = || Pass::from(Caller::Nobody);
        let state = self.state();
        let walls = state == State::Setup { walls: true };
        if reads && is_open(m, path) {
            // With a key /healthz shows more, with a cookie /api/v1/login shows the owner.
            return Ok(key.map(Pass::from).or_else(browser).unwrap_or_else(nobody));
        }
        if reads && path == UPDATE && request::from_this_device(peer, headers) {
            return Ok(nobody());
        }
        if reads && path == SETUP_CODE && request::shown_on_this_device(peer, headers) {
            return Ok(nobody());
        }
        if reads && path == FORGOT && request::own_screen(peer, headers) {
            return Ok(nobody());
        }
        // An extension with host permission also gets the browser's cookies. For extensions, only a
        // key or the token for the frame around Sunrise TV counts. An allowlist, if set, applies in
        // addition.
        let extension = self.policy.extension_listed(headers);
        if extension == Some(Some(false)) {
            return Err(forbidden("This browser extension is not allowed"));
        }
        if let Some(caller) = key {
            if people_only(m, path) {
                return Err(forbidden(
                    "API keys cannot do this. Please sign in to PiDash.",
                ));
            }
            return Ok(caller.into());
        }
        if extension.is_some() {
            let pass = screen().or_else(|| walls.then(|| Caller::Open.into()));
            let needs_key = || {
                unauthorized(
                    "api_key_required",
                    "This browser extension needs an API key. Create one on the device with `sudo pidash key add youtube`.",
                )
            };
            return pass.filter(|_| for_screens(m, path)).ok_or_else(|| {
                self.extension_refused(ip, m, path, headers);
                self.refused_key(headers).unwrap_or_else(needs_key)
            });
        }
        // Pages may be opened from anywhere: they change nothing, and the wall display is shown as a
        // frame around Sunrise TV on a foreign page.
        if !page && request::cross_origin(headers) {
            return Err(forbidden("cross-origin request denied"));
        }
        let pass = browser().unwrap_or_else(|| match walls {
            true => Caller::Open.into(),
            false => nobody(),
        });
        let first_setup = |id| path == SCREENS && self.is_setting_up(id);
        match pass.caller {
            Caller::Device(id)
                if needs_fresh(m, path) && !self.is_fresh(id) && !first_setup(id) =>
            {
                if page {
                    return Err(to(&format!("/login?again&next={path}")));
                }
                Err(Box::new(coded_response(
                    StatusCode::FORBIDDEN,
                    "reauth_required",
                    "Please enter your password again to do this.",
                )))
            }
            Caller::Device(_) => Ok(pass),
            Caller::Screen(_) | Caller::Open if for_screens(m, path) => Ok(pass),
            _ if is_open(m, path) => Ok(pass),
            // `path` is one of our own pages here, never a foreign address.
            _ if page && is_control_page(path) => Err(to(&format!("/login?next={path}"))),
            _ if page && path == "/" => Err(to(&pairing(req.uri().query()))),
            _ if page => Err(to("/login")),
            Caller::Screen(_) => Err(forbidden(
                "This browser is a screen and can only show things. Please sign in to PiDash.",
            )),
            _ if matches!(state, State::Setup { .. }) => Err(unauthorized(
                "login_required",
                "Open PiDash in a browser and create your account first.",
            )),
            _ => Err(self.who_are_you(headers)),
        }
    }

    /// The 401 for an address of the API. Without the cookie of a browser this is a program (Stream
    /// Deck, script), and its owner needs to know about keys.
    fn who_are_you(&self, headers: &HeaderMap) -> Box<Response> {
        if let Some(refused) = self.refused_key(headers) {
            return refused;
        }
        let message = match cookies(headers, COOKIE).next() {
            Some(_) => "Please sign in to PiDash.",
            None => "Please sign in to PiDash. A program needs an API key: create one on the device with `sudo pidash key add NAME` and send it as `Authorization: Bearer KEY`.",
        };
        unauthorized("login_required", message)
    }

    /// A key was sent, but it does not count: says why. `None`: no key (the proof of the frame
    /// around Sunrise TV has a dot) or no account yet, when no key works.
    fn refused_key(&self, headers: &HeaderMap) -> Option<Box<Response>> {
        let given = request::bearer(headers).filter(|k| !k.contains('.'))?;
        if self.state() != State::Account {
            return None;
        }
        let waits = self.find(&hash(&given)).is_some_and(|c| c.undecided);
        let why = match waits {
            true => {
                "This API key is older than your account. Choose Keep in PiDash, \
                 Settings → Account, or remove it there."
            }
            false => {
                "This API key is not valid. Create a new one on the device with `sudo pidash key add NAME`."
            }
        };
        Some(unauthorized("api_key_required", why))
    }
}

pub(crate) fn no_remote_access() -> Response {
    *forbidden("PiDash is only available on the home network.")
}

fn forbidden(message: &str) -> Box<Response> {
    Box::new(coded_response(StatusCode::FORBIDDEN, "forbidden", message))
}

fn unauthorized(code: &str, message: &str) -> Box<Response> {
    let mut r = coded_response(StatusCode::UNAUTHORIZED, code, message);
    r.headers_mut()
        .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
    Box::new(r)
}

/// The wall display is not paired: the login page shows a code. It gets the query along (kiosk mode,
/// room), to return to the same wall afterwards; it takes over only what it knows (login.js, wallPage).
fn pairing(query: Option<&str>) -> String {
    match query {
        Some(q) if !q.is_empty() => format!("/login?screen&{q}"),
        _ => "/login?screen".into(),
    }
}

fn to(url: &str) -> Box<Response> {
    Box::new(Redirect::to(url).into_response())
}
