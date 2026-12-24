//! Sign-in: who may see and control PiDash. There is one account per device, with a user name and
//! a password ([`account`]). The first one is created by whoever knows the code shown on the device
//! ([`setup`]).
//!
//! Rules ([`Gate::check`], called from [`crate::web::csrf_guard`]):
//! - Everything needs credentials, including reads and files. New routes are therefore protected
//!   by default; only what is needed to sign in is open ([`is_open`]).
//! - The owner's browser (cookie): everything. A paired screen (cookie): display only
//!   ([`SCREEN_READS`], [`SCREEN_WRITES`]). API keys and `PIDASH_API_TOKEN` (bearer): control, but
//!   not manage ([`PEOPLE_ONLY`]), and only while there is an account.
//! - If the device was in use before accounts existed, its wall displays keep working until one is
//!   created ([`State::Setup`]). The call to prayer never depends on signing in.
//! - PiDash runs over http in the home network, which can be sniffed. A cookie is therefore only
//!   valid from the address it was issued to ([`Client::addr`]); otherwise sign in again.
//! - The frame around Sunrise TV (extensions/sunrise-tv) gets no cookie. It uses the token derived from one,
//!   [`Gate::frame_token`], with the rights of a screen.
//! - Management happens on the device ([`cli`]): `pidash key` for API keys, `pidash login-reset`
//!   forgets the account, browsers, screens and keys. Only the latter clears the way for a new
//!   account: if the account is lost in any other way, PiDash stays locked ([`State::Locked`]).
//!
//! ONE JSON value is stored in `kv`: the account and the SHA-256 of the secrets (256 random bits, for
//! which a slow hash would gain nothing). Checks run against the copy in memory.

mod account;
pub(crate) mod cli;
pub(crate) mod flow;
mod screens;
mod setup;
mod tries;

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::extract::{ConnectInfo, Request};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use parking_lot::{Mutex, RwLock};
use ring::hmac;
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use tokio::sync::Semaphore;

use crate::db::{self, Db};
use crate::error::{coded_response, AppError};
use crate::google::{Google, CALLBACK};
use crate::request::{self, RequestPolicy};
use account::{same_user, Account, OldAccount};
use flow::Flows;
use screens::Screens;
use setup::Setup;
use tries::Tries;

/// The name is older than the sign-in; backups leave out exactly this value.
const KV_KEY: &str = "pairing";
const COOKIE: &str = "pidash_device";
/// Secret of a browser that is waiting to be paired as a screen.
const SCREEN_COOKIE: &str = "pidash_screen";
const DAY: i64 = 86_400;
/// The longest lifetime browsers accept; renewed on use.
const COOKIE_DAYS: i64 = 400;
/// After this the owner must sign in again, even when using PiDash every day.
const DEVICE_DAYS: i64 = 400;
/// An unused browser expires earlier.
const DEVICE_IDLE_DAYS: i64 = 90;
/// Write "last used" once an hour at most (SD card).
const TOUCH_SECS: i64 = 3600;
const MAX_CLIENTS: usize = 50;
const MAX_NAME: usize = 40;
/// The shortest interval for checking whether [`cli`] changed something.
const RELOAD_EVERY: Duration = Duration::from_secs(2);
/// For this long after entering the password, sensitive actions are allowed ([`needs_fresh`]).
const FRESH: Duration = Duration::from_secs(15 * 60);
/// How often an open event stream checks whether its session is still valid.
const STREAM_CHECK: Duration = Duration::from_millis(if cfg!(test) { 20 } else { 10_000 });

/// API paths a paired screen may read: what the wall display shows.
pub(crate) const SCREEN_READS: &[&str] = &[
    "/api/appointments",
    "/api/audio",
    "/api/time",
    "/api/today",
    "/api/v1/audio/events",
    "/api/v1/audio/nowplaying",
    "/api/v1/displays/alerts",
    "/api/v1/playlists",
    "/api/v1/problems",
    "/api/v1/radio",
    "/api/v1/sunrise",
    "/api/v1/volume",
    "/api/weather",
];

/// What the browser extension (extensions/sunrise-tv) reports on the wall displays: state of the picture,
/// channel list, window closed.
pub(crate) const SCREEN_WRITES: &[&str] = &[
    "/api/v1/sunrise/channels",
    "/api/v1/sunrise/close",
    "/api/v1/sunrise/failed",
    "/api/v1/sunrise/state",
    FRAME,
];

const LOGIN: &str = "/api/v1/login";
const SCREEN: &str = "/api/v1/login/screen";
/// A single browser, screen or key.
const CLIENT: &str = "/api/v1/login/clients/";
/// Token for the frame around Sunrise TV.
const FRAME: &str = "/api/v1/login/screen/frame";
/// Creates the first account.
const SETUP: &str = "/api/v1/login/setup";
/// The code for it, only for the device itself.
pub(crate) const SETUP_CODE: &str = "/api/v1/login/setup-code";
/// Asked by pidash-update.sh on the device without a key: is a prayer near?
const UPDATE: &str = "/api/v1/update";
const CONNECTIONS: &str = "/api/v1/profile/connections";
const OUTLOOK: &str = "/api/v1/profile/outlook";
const CONNECT_CALENDAR: &str = "/login/google/calendar";

/// Only for the signed-in owner. A stolen key must not issue new keys, pair or remove devices, or
/// get at the backup or the calendar.
const PEOPLE_ONLY: &[&str] = &[
    LOGIN,
    CONNECT_CALENDAR,
    "/api/v1/backup",
    "/api/v1/devices",
    "/api/v1/plugins",
    "/api/v1/profile",
];

fn people_only(path: &str) -> bool {
    let under = |base: &&str| {
        let rest = path.strip_prefix(*base);
        rest.is_some_and(|p| p.is_empty() || p.starts_with('/'))
    };
    PEOPLE_ONLY.iter().any(under)
}

fn is_read(m: &Method) -> bool {
    [Method::GET, Method::HEAD, Method::OPTIONS].contains(m)
}

/// Pages for controlling PiDash: without a sign-in they lead to the sign-in page.
pub(crate) fn is_control_page(path: &str) -> bool {
    matches!(
        path,
        "/home"
            | "/listen"
            | "/devices"
            | "/settings"
            // Former addresses, they redirect.
            | "/profile"
            | "/listen/music"
            | "/listen/tv"
            | "/house/lights"
            | "/house/desk"
            | "/house/displays"
            | "/start"
    ) || settings_page(path)
}

/// Every page of the settings, also a former one and one of a feature that is switched off: they
/// redirect. Not the files next to them.
fn settings_page(path: &str) -> bool {
    let page = path.strip_prefix("/settings/");
    page.is_some_and(|p| !p.is_empty() && !p.contains(['/', '.']))
}

/// Everything a person opens as an address: a redirect helps more than a 401 here.
fn is_page(path: &str) -> bool {
    is_control_page(path)
        || matches!(
            path,
            "/" | "/login"
                | CONNECT_CALENDAR
                | "/cockpit"
                | "/automations"
                | "/house"
                | "/settings/audio"
                | "/settings/catalogue"
                | "/settings/automations"
        )
}

/// Without any credentials: the sign-in page with its files, sign-in and setup, the return from Google
/// (there the flow that was begun counts, [`flow`]), the pairing of a screen, the signed browser
/// extension (Chrome fetches it without a cookie; it contains nothing secret) and `/healthz` (then
/// only "ok").
pub(crate) fn is_open(m: &Method, path: &str) -> bool {
    if path == SCREEN {
        return is_read(m) || m == Method::POST;
    }
    if m == Method::POST {
        return [LOGIN, SETUP].contains(&path);
    }
    // `/r/{rev}/…`: the same file with its revision in the address.
    let file = path
        .strip_prefix("/r/")
        .and_then(|p| p.find('/').map(|i| &p[i..]))
        .unwrap_or(path);
    let dirs = [
        "/fonts/",
        "/icons/",
        "/pages/login/",
        "/settings/js/",
        "/ext/pidash-tv/",
    ];
    is_read(m)
        && (matches!(path, LOGIN | "/login" | CALLBACK | "/healthz")
            || file == "/settings/settings.css"
            || dirs.iter().any(|d| file.starts_with(d)))
}

/// May a paired screen do this?
fn for_screens(m: &Method, path: &str) -> bool {
    if !is_read(m) {
        return m == Method::POST && SCREEN_WRITES.contains(&path);
    }
    SCREEN_READS.contains(&path)
        || !path.starts_with("/api/") && !is_control_page(path) && !people_only(path)
}

/// Anything that would give a thief at an open browser permanent access or data to take away, and
/// connecting or disconnecting a calendar. Not the switches of the plugins: they give no access,
/// erase nothing, and the next click undoes them.
fn needs_fresh(m: &Method, path: &str) -> bool {
    m == Method::POST && path == "/api/v1/login/screens"
        || m == Method::POST && path.starts_with(CLIENT)
        || path.starts_with("/api/v1/backup/")
        || m == Method::POST && [CONNECTIONS, OUTLOOK].contains(&path)
        || m == Method::DELETE && path.starts_with(CONNECTIONS)
        || path == CONNECT_CALENDAR
}

/// The table of this file in words, for the reviewed list of the plugins' routes.
#[cfg(test)]
pub(crate) fn who_may(m: &Method, path: &str) -> String {
    if is_open(m, path) {
        return "everyone".into();
    }
    let owner = match needs_fresh(m, path) {
        true => "owner after a recent password check",
        false => "owner",
    };
    let key = (!people_only(path)).then_some("API key");
    let screen = for_screens(m, path).then_some("screen");
    let all = [Some(owner), key, screen];
    all.into_iter().flatten().collect::<Vec<_>>().join(", ")
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Kind {
    /// The owner's browser.
    Device,
    /// Paired screen: may only display.
    Screen,
    Key,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Client {
    pub id: u32,
    pub kind: Kind,
    pub name: String,
    hash: String,
    pub created: i64,
    pub last_used: i64,
    /// Only valid from here; `None` for keys.
    #[serde(default)]
    addr: Option<IpAddr>,
    /// A key that is or may be older than the account: in 0.10.1 anyone in the home network could
    /// create one before the account existed. It is only valid once the owner keeps it
    /// ([`Gate::keep`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub undecided: bool,
}

impl Client {
    fn expired(&self, now: i64) -> bool {
        let idle = now - self.last_used;
        match self.kind {
            Kind::Key => false,
            Kind::Screen => idle > COOKIE_DAYS * DAY,
            Kind::Device => idle > DEVICE_IDLE_DAYS * DAY || now - self.created > DEVICE_DAYS * DAY,
        }
    }
}

/// Version 0.10.1 reads the same value: it sees `enabled` (and stays locked after a rollback), its own
/// account and the keys. That is why the new account is not in `account`, and why screens are kept
/// separately: 0.10.1 does not know their kind.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Stored {
    /// Was there ever an account? Then only `pidash login-reset` clears the way for a new one.
    enabled: bool,
    last_id: u32,
    clients: Vec<Client>,
    #[serde(default)]
    screens: Vec<Client>,
    #[serde(default)]
    owner: Option<Account>,
    /// Account from 0.10.1, until the first sign-in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    account: Option<OldAccount>,
    /// Before the first account, displaying is locked as well. If the value is missing, the device
    /// was already in use without an account.
    #[serde(default)]
    closed: bool,
    /// Were the keys from before the account sorted out ([`Stored::doubt_old_keys`])? 0.10.1 does not
    /// know this value: if it writes after a rollback, the question is asked again.
    #[serde(default)]
    keys_checked: bool,
}

/// The state of the account.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum State {
    Account,
    /// None yet. `walls`: until then the wall displays keep working.
    Setup {
        walls: bool,
    },
    /// Lost or unreadable: locked until someone intervenes on the device.
    Locked,
}

impl Stored {
    fn state(&self) -> State {
        if self.owner.is_some() || self.account.is_some() {
            State::Account
        } else if self.enabled {
            State::Locked
        } else {
            State::Setup {
                walls: !self.closed,
            }
        }
    }

    /// Once per account: keys that may be older wait for the owner. Ids increase, and with a new
    /// account 0.10.1 signed out all browsers and signed in the first one. So everything before the
    /// first browser is older. If no browser is left, any key may be.
    fn doubt_old_keys(&mut self) {
        if self.keys_checked || self.state() != State::Account {
            return;
        }
        let browsers = self.clients.iter().filter(|c| c.kind == Kind::Device);
        let first = browsers.map(|c| c.id).min().unwrap_or(u32::MAX);
        let keys = self.clients.iter_mut().filter(|c| c.kind == Kind::Key);
        keys.filter(|c| c.id < first)
            .for_each(|c| c.undecided = true);
        self.keys_checked = true;
    }

    fn user(&self) -> Option<&str> {
        let old = self.account.as_ref().map(|a| a.user.as_str());
        self.owner.as_ref().map(|a| a.user.as_str()).or(old)
    }

    /// Signs everyone out; the account and API keys stay.
    fn sign_out_all(&mut self) {
        self.screens.clear();
        self.clients.retain(|c| c.kind == Kind::Key);
    }

    fn all(&self) -> impl Iterator<Item = &Client> {
        self.clients.iter().chain(&self.screens)
    }

    fn take(&mut self, id: u32) -> Option<Client> {
        let gone = self.all().find(|c| c.id == id).cloned();
        self.clients.retain(|c| c.id != id);
        self.screens.retain(|c| c.id != id);
        gone
    }

    fn add(
        &mut self,
        kind: Kind,
        name: &str,
        hash: String,
        addr: Option<IpAddr>,
    ) -> Result<u32, AppError> {
        let now = db::now();
        self.clients.retain(|c| !c.expired(now));
        self.screens.retain(|c| !c.expired(now));
        if self.all().count() >= MAX_CLIENTS && kind == Kind::Device {
            // The browser unused for longest makes room.
            let old = self.clients.iter().filter(|c| c.kind == Kind::Device);
            if let Some(id) = old.min_by_key(|c| c.last_used).map(|c| c.id) {
                self.take(id);
            }
        }
        if self.all().count() >= MAX_CLIENTS {
            return Err(AppError::Conflict(format!(
                "Too many browsers, screens and keys (at most {MAX_CLIENTS}). Remove one first."
            )));
        }
        self.last_id += 1;
        let list = match kind {
            Kind::Screen => &mut self.screens,
            _ => &mut self.clients,
        };
        list.push(Client {
            id: self.last_id,
            kind,
            name: name.to_string(),
            hash,
            created: now,
            last_used: now,
            addr,
            undecided: false,
        });
        Ok(self.last_id)
    }
}

/// No `Secure` in the home network: PiDash has no certificate.
fn cookie(name: &str, value: &str, age: u64, site: &str) -> Option<HeaderValue> {
    let text = format!("{name}={value}; Path=/; Max-Age={age}; HttpOnly; SameSite={site}");
    let mut v = HeaderValue::from_str(&text).ok()?;
    v.set_sensitive(true);
    Some(v)
}

pub(crate) fn session_cookie(token: &str) -> Option<HeaderValue> {
    cookie(COOKIE, token, (COOKIE_DAYS * DAY) as u64, "Strict")
}

pub(crate) fn no_session() -> Option<HeaderValue> {
    cookie(COOKIE, "", 0, "Strict")
}

/// Who sends the request.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Caller {
    /// There is no account yet and the device's wall displays keep working until then: anyone in
    /// the home network may do what a screen may do.
    Open,
    /// Without credentials, on an open address.
    Nobody,
    Device(u32),
    Screen(u32),
    Key(u32),
    /// `PIDASH_API_TOKEN`.
    EnvToken,
}

impl Caller {
    /// Id in the list of browsers and keys.
    pub(crate) fn id(self) -> Option<u32> {
        match self {
            Caller::Device(id) | Caller::Screen(id) | Caller::Key(id) => Some(id),
            _ => None,
        }
    }
}

/// Why a password or code did not work.
#[derive(Debug)]
pub(crate) enum Denied {
    /// Too many attempts.
    Later,
    Wrong,
    Error(AppError),
}

impl From<AppError> for Denied {
    fn from(e: AppError) -> Self {
        Denied::Error(e)
    }
}

/// Response with cookies; none of this belongs in a cache.
pub(crate) fn with_cookies(
    r: impl IntoResponse,
    cookies: impl IntoIterator<Item = HeaderValue>,
) -> Response {
    let mut r = r.into_response();
    let h = r.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    for c in cookies {
        h.append(header::SET_COOKIE, c);
    }
    r
}

/// Attached to every request by the guard.
#[derive(Clone)]
pub(crate) struct Visitor {
    pub gate: Arc<Gate>,
    pub caller: Caller,
}

impl Visitor {
    /// Only the signed-in owner; the guard lets nothing else through.
    pub(crate) fn owner(&self) -> Result<(), AppError> {
        let here = matches!(self.caller, Caller::Device(id) if self.gate.is_signed_in(id));
        let none = || AppError::NotFound("Nobody is signed in on this PiDash.".into());
        (here && self.gate.user().is_some())
            .then_some(())
            .ok_or_else(none)
    }

    /// Ends as soon as the credentials are no longer valid (for responses that stay open).
    pub(crate) async fn ended(&self) {
        while self.gate.valid(self.caller) {
            self.gate.refresh();
            tokio::time::sleep(STREAM_CHECK).await;
        }
    }
}

/// Allowed through: who, and a new cookie if one is due.
pub(crate) struct Pass {
    pub caller: Caller,
    pub renew: Option<HeaderValue>,
}

impl From<Caller> for Pass {
    fn from(caller: Caller) -> Self {
        Pass {
            caller,
            renew: None,
        }
    }
}

/// Erases the previous owner's personal files ([`crate::plugins::Plugins::forget_owner`]).
type Forget = Box<dyn Fn() -> Result<(), AppError> + Send + Sync>;

pub(crate) struct Gate {
    db: Db,
    policy: Arc<RequestPolicy>,
    pub google: Arc<Google>,
    /// `None`: no randomness from the system, so no sign-in.
    pub flows: Option<Flows>,
    stored: RwLock<Stored>,
    loaded: Mutex<Instant>,
    tries: Mutex<Tries>,
    /// Mistyped codes; they do not count as failed sign-in attempts.
    code_tries: Mutex<Tries>,
    screens: Mutex<Screens>,
    setup: Mutex<Setup>,
    /// At most two passwords are hashed at once: memory and CPU belong to the wall display.
    pub hashing: Arc<Semaphore>,
    /// When the password was last entered in a session. In memory only: after a restart no session
    /// is fresh.
    signed_in: Mutex<HashMap<u32, Instant>>,
    forget: Forget,
}

impl Gate {
    /// Is the setup assistant still open ([`crate::start`])?
    pub fn first_start(&self) -> bool {
        crate::start::step(&self.db) != crate::start::Step::Done
    }

    pub(crate) fn of(state: &Arc<crate::AppState>) -> Self {
        let (policy, google) = (state.infra.policy.clone(), state.infra.google.clone());
        let s = state.clone();
        let forget = Box::new(move || Ok(s.plugins.forget_owner(&s)?));
        Self::new(state.db.clone(), policy, google, forget)
    }

    fn new(db: Db, policy: Arc<RequestPolicy>, google: Arc<Google>, forget: Forget) -> Self {
        let stored = load(&db);
        match stored.state() {
            State::Account => {
                tracing::info!(clients = stored.all().count(), "Access requires signing in")
            }
            State::Setup { .. } => {
                tracing::warn!("No account yet: create it in a browser, code: pidash setup-code")
            }
            State::Locked => {
                tracing::error!(
                    "Locked: the account is missing or unreadable (to fix: pidash login-reset)"
                )
            }
        }
        let flows = Flows::new()
            .inspect_err(|e| tracing::error!(error = %e, "Sign-in is not possible"))
            .ok();
        Gate {
            db,
            policy,
            google,
            flows,
            stored: RwLock::new(stored),
            loaded: Mutex::new(Instant::now()),
            tries: Mutex::default(),
            code_tries: Mutex::default(),
            screens: Mutex::default(),
            setup: Mutex::default(),
            hashing: Arc::new(Semaphore::new(2)),
            signed_in: Mutex::default(),
            forget,
        }
    }

    pub(crate) fn state(&self) -> State {
        self.stored.read().state()
    }

    pub(crate) fn user(&self) -> Option<String> {
        self.stored.read().user().map(String::from)
    }

    pub(crate) fn clients(&self) -> Vec<Client> {
        let now = db::now();
        let stored = self.stored.read();
        stored.all().filter(|c| !c.expired(now)).cloned().collect()
    }

    /// Are keys from before the account waiting for the owner?
    pub(crate) fn keys_waiting(&self) -> bool {
        self.stored.read().clients.iter().any(|c| c.undecided)
    }

    /// Picks up what [`cli`] changed in another process. If the database does not answer, the last
    /// state stays in effect.
    pub(crate) fn refresh(&self) {
        {
            let mut at = self.loaded.lock();
            if at.elapsed() < RELOAD_EVERY {
                return;
            }
            *at = Instant::now();
        }
        // Same lock order as in `edit`: `stored` first, then the database.
        let mut stored = self.stored.write();
        match db::try_kv_get(&self.db, KV_KEY)
            .map_err(AppError::from)
            .and_then(parse)
        {
            Ok(s) => {
                let had = stored.user().is_some();
                *stored = s;
                // `pidash login-reset`: still under the lock, before anyone reads anything.
                if had && matches!(stored.state(), State::Setup { .. }) {
                    if let Err(e) = (self.forget)() {
                        tracing::error!(error = %e, "Could not delete the personal files of the previous account");
                    }
                }
            }
            Err(e) => tracing::warn!(error = %e, "Could not reload the sign-in data"),
        }
    }

    /// Reads, changes and writes the database and the copy in memory; on `Err` both stay as they were.
    fn edit<T>(&self, f: impl FnOnce(&mut Stored) -> Result<T, AppError>) -> Result<T, AppError> {
        let mut cache = self.stored.write();
        let mut new = None;
        let mut out = None;
        db::try_kv_update(&self.db, KV_KEY, |old| {
            let result = parse(old).and_then(|mut s| {
                let value = f(&mut s)?;
                s.enabled |= s.state() == State::Account;
                let json = to_json(&s)?;
                new = Some(s);
                Ok((value, json))
            });
            match result {
                Ok((value, json)) => {
                    out = Some(Ok(value));
                    vec![(KV_KEY.to_string(), json)]
                }
                Err(e) => {
                    out = Some(Err(e));
                    Vec::new()
                }
            }
        })?;
        if let Some(s) = new {
            *cache = s;
        }
        out.unwrap_or_else(|| Err(AppError::Internal("kv pairing: not executed".into())))
    }

    // ------------------------------ Credentials ------------------------------

    /// Valid entry for the hash of a secret. All entries are compared, in constant time.
    fn find(&self, hash: &str) -> Option<Client> {
        let stored = self.stored.read();
        let hit = stored.all().fold(None, |hit, c| {
            match request::ct_eq(c.hash.as_bytes(), hash.as_bytes()) {
                true => Some(c),
                false => hit,
            }
        });
        hit.filter(|c| !c.expired(db::now())).cloned()
    }

    fn valid(&self, caller: Caller) -> bool {
        let stored = self.stored.read();
        let account = stored.state() == State::Account;
        match caller {
            Caller::Open => stored.state() == State::Setup { walls: true },
            Caller::Nobody => false,
            Caller::EnvToken => account,
            Caller::Key(_) if !account => false,
            Caller::Device(id) | Caller::Screen(id) | Caller::Key(id) => {
                let c = stored.all().find(|c| c.id == id);
                c.is_some_and(|c| !c.expired(db::now()) && !c.undecided)
            }
        }
    }

    /// Valid bearer: an API key or `PIDASH_API_TOKEN`. Neither works without an account.
    pub(crate) fn bearer(&self, headers: &HeaderMap) -> Option<Caller> {
        if self.state() != State::Account {
            return None;
        }
        if self.policy.bearer_ok(headers) {
            return Some(Caller::EnvToken);
        }
        let key = self.find(&hash(&request::bearer(headers)?));
        let key = key.filter(|c| c.kind == Kind::Key && !c.undecided)?;
        self.touch(&key);
        Some(Caller::Key(key.id))
    }

    /// Signed-in browser or screen with the address `ip`, plus a new cookie if the last use was
    /// some time ago.
    fn browser(&self, ip: IpAddr, headers: &HeaderMap) -> Option<Pass> {
        let mut tokens = cookies(headers, COOKIE);
        tokens.find_map(|token| {
            let c = self.find(&hash(token)).filter(|c| c.addr == Some(ip))?;
            let caller = match c.kind {
                Kind::Device => Caller::Device(c.id),
                Kind::Screen => Caller::Screen(c.id),
                Kind::Key => return None,
            };
            let renew = self.touch(&c).then(|| session_cookie(token)).flatten();
            Some(Pass { caller, renew })
        })
    }

    /// The owner's session in this browser, even if its address changed: the new sign-in replaces
    /// it.
    pub(crate) fn known(&self, headers: &HeaderMap) -> Option<u32> {
        let mut found = cookies(headers, COOKIE).filter_map(|t| self.find(&hash(t)));
        found.find(|c| c.kind == Kind::Device).map(|c| c.id)
    }

    /// Token for the frame around Sunrise TV, where the browser sends no cookies. It is derived from
    /// the session `id`, so it ends with it, and it may only display.
    pub(crate) fn frame_token(&self, id: u32) -> Option<String> {
        let stored = self.stored.read();
        let c = stored.all().find(|c| c.id == id && c.kind != Kind::Key)?;
        let key = hmac::Key::new(hmac::HMAC_SHA256, c.hash.as_bytes());
        Some(format!("{id}.{}", hex(hmac::sign(&key, b"frame").as_ref())))
    }

    fn frame(&self, ip: IpAddr, headers: &HeaderMap) -> Option<Pass> {
        let given = request::bearer(headers)?;
        let id = given.split_once('.')?.0.parse().ok()?;
        let want = self.frame_token(id)?;
        let c = self.clients().into_iter().find(|c| c.id == id)?;
        let good = request::ct_eq(want.as_bytes(), given.as_bytes()) && c.addr == Some(ip);
        good.then(|| {
            self.touch(&c);
            Caller::Screen(id).into()
        })
    }

    /// `true` if "last used" was due.
    fn touch(&self, c: &Client) -> bool {
        let now = db::now();
        if (now - c.last_used).abs() < TOUCH_SECS {
            return false;
        }
        let written = self.edit(|s| {
            let mut all = s.clients.iter_mut().chain(&mut s.screens);
            if let Some(x) = all.find(|x| x.id == c.id) {
                x.last_used = now;
            }
            Ok(())
        });
        if let Err(e) = written {
            tracing::warn!(error = %e, "Could not store the last use");
        }
        true
    }

    /// Was the password entered in this session within the last [`FRESH`]?
    fn is_fresh(&self, id: u32) -> bool {
        let at = self.signed_in.lock().get(&id).copied();
        at.is_some_and(|t| t.elapsed() < FRESH)
    }

    /// Is the session `id` of an owner's browser still valid?
    pub(crate) fn is_signed_in(&self, id: u32) -> bool {
        let clients = self.clients();
        let device = clients.iter().any(|c| c.id == id && c.kind == Kind::Device);
        device && self.valid(Caller::Device(id))
    }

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
        // An extension with host permission also gets the browser's cookies. For extensions, only a
        // key or the token for the frame around Sunrise TV counts. An allowlist, if set, applies in
        // addition.
        let extension = self.policy.extension_listed(headers);
        if extension == Some(Some(false)) {
            return Err(forbidden("This browser extension is not allowed"));
        }
        if let Some(caller) = key {
            if !reads && path.starts_with("/api/v1/update/") || people_only(path) {
                return Err(forbidden(
                    "API keys cannot do this. Please sign in to PiDash.",
                ));
            }
            return Ok(caller.into());
        }
        if extension.is_some() {
            let pass = screen().or_else(|| walls.then(|| Caller::Open.into()));
            return pass.filter(|_| for_screens(m, path)).ok_or_else(|| {
                unauthorized(
                    "api_key_required",
                    "This browser extension needs an API key. Create one on the device with `pidash key add`.",
                )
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
        match pass.caller {
            Caller::Device(id) if needs_fresh(m, path) && !self.is_fresh(id) => {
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
            _ if page && path == "/" => Err(to("/login?screen")),
            _ if page => Err(to("/login")),
            Caller::Screen(_) => Err(forbidden(
                "This browser is a screen and can only show things. Please sign in to PiDash.",
            )),
            _ if matches!(state, State::Setup { .. }) => Err(unauthorized(
                "login_required",
                "Open PiDash in a browser and create your account first.",
            )),
            _ => Err(unauthorized("login_required", "Please sign in to PiDash.")),
        }
    }

    // ------------------------------ Management ------------------------------

    /// The code for the first account, to be shown on the device; `None`: there already is one.
    pub(crate) fn setup_code(&self) -> Result<Option<String>, AppError> {
        match self.state() {
            State::Setup { .. } => self.setup.lock().show(Instant::now()).map(Some),
            _ => Ok(None),
        }
    }

    /// Creates the first account and signs the browser in. Slow, like everything here that takes a
    /// password: only call it through `api::login::blocking`.
    pub(crate) fn create(
        &self,
        ip: IpAddr,
        code: &str,
        (user, password): (&str, &str),
        browser: &str,
    ) -> Result<String, Denied> {
        let exists = || AppError::Conflict("This PiDash already has an account.".into());
        if !matches!(self.state(), State::Setup { .. }) {
            return Err(exists().into());
        }
        let now = Instant::now();
        if !self.tries.lock().take(ip, now) {
            return Err(Denied::Later);
        }
        if !self.setup.lock().check(code, now) {
            self.event("account not created", &ip.to_string(), "error");
            return Err(Denied::Wrong);
        }
        // The code is right: a bad name or password does not count as a failed attempt.
        self.tries.lock().clear(ip);
        let account = Account::new(user, password)?;
        let secret = random_hex()?;
        // Also covers an old account that vanished without `login-reset` (new database).
        (self.forget)()?;
        let id = self.edit(|s| {
            // Someone else who had the code at the same time comes too late.
            if !matches!(s.state(), State::Setup { .. }) {
                return Err(exists());
            }
            s.owner = Some(account);
            let keys = s.clients.iter_mut().filter(|c| c.kind == Kind::Key);
            keys.for_each(|c| c.undecided = true);
            s.keys_checked = true;
            s.add(Kind::Device, browser, hash(&secret), Some(ip))
        })?;
        self.setup.lock().done();
        self.now_fresh(id, None);
        crate::start::account_created(&self.db, self.keys_waiting());
        self.log("account created", &format!("{browser} ({ip})"));
        Ok(secret)
    }

    /// Signs the browser in and returns its new secret; the session `old` it had until now ends.
    pub(crate) fn sign_in(
        &self,
        ip: IpAddr,
        (user, password): (&str, &str),
        old: Option<u32>,
        browser: &str,
    ) -> Result<String, Denied> {
        let salt = self.check_password(ip, Some(user), password)?;
        let secret = random_hex()?;
        let id = self.edit(|s| {
            same_account(s, &salt)?;
            if let Some(old) = old {
                s.take(old);
            }
            s.add(Kind::Device, browser, hash(&secret), Some(ip))
        })?;
        self.now_fresh(id, old);
        if self.keys_waiting() {
            crate::start::keys_waiting(&self.db);
        }
        self.log("signed in", &format!("{browser} ({ip})"));
        Ok(secret)
    }

    /// New password: all other browsers are signed out, this one gets a new secret. Screens stay,
    /// because they may only display.
    pub(crate) fn change_password(
        &self,
        ip: IpAddr,
        old: u32,
        (current, new): (&str, &str),
        browser: &str,
    ) -> Result<String, Denied> {
        let salt = self.check_password(ip, None, current)?;
        let account = Account::new(&self.user().unwrap_or_default(), new)?;
        let secret = random_hex()?;
        let id = self.edit(|s| {
            same_account(s, &salt)?;
            s.owner = Some(account);
            s.clients.retain(|c| c.kind != Kind::Device);
            s.add(Kind::Device, browser, hash(&secret), Some(ip))
        })?;
        self.now_fresh(id, Some(old));
        self.log("password changed", &format!("{browser} ({ip})"));
        Ok(secret)
    }

    /// Password entered again: sensitive actions are allowed after this ([`needs_fresh`]).
    pub(crate) fn confirm(&self, ip: IpAddr, id: u32, password: &str) -> Result<(), Denied> {
        self.check_password(ip, None, password)?;
        self.now_fresh(id, None);
        Ok(())
    }

    /// If the password is right, returns the account's salt. When storing, it tells whether the
    /// account is still the same.
    fn check_password(
        &self,
        ip: IpAddr,
        user: Option<&str>,
        password: &str,
    ) -> Result<[u8; 16], Denied> {
        let (new, old) = {
            let s = self.stored.read();
            (s.owner.clone(), s.account.clone())
        };
        if new.is_none() && old.is_none() {
            let text = "There is no account to sign in to.";
            return Err(AppError::Conflict(text.into()).into());
        }
        if !self.tries.lock().take(ip, Instant::now()) {
            tracing::warn!(%ip, "too many sign-in attempts");
            return Err(Denied::Later);
        }
        // Always hash, even for a wrong name: otherwise the duration would give the name away.
        let known = |name: &str| user.is_none_or(|u| same_user(u, name));
        let salt = match (new, old) {
            (Some(a), _) => (a.password_ok(password) && known(&a.user)).then_some(a.salt),
            (None, Some(a)) if a.password_ok(password) && known(&a.user) => {
                Some(self.renew(&a, password)?)
            }
            _ => None,
        };
        let Some(salt) = salt else {
            self.event("sign-in failed", &ip.to_string(), "error");
            return Err(Denied::Wrong);
        };
        self.tries.lock().clear(ip);
        Ok(salt)
    }

    /// Replaces the account from 0.10.1 by the same one with the current hash.
    fn renew(&self, old: &OldAccount, password: &str) -> Result<[u8; 16], AppError> {
        let new = old.renewed(password)?;
        let salt = new.salt;
        self.edit(|s| {
            if !s.account.as_ref().is_some_and(|a| a.same(old)) {
                return Err(changed());
            }
            s.account = None;
            s.owner = Some(new);
            Ok(salt)
        })
    }

    fn now_fresh(&self, id: u32, old: Option<u32>) {
        let now = Instant::now();
        let mut at = self.signed_in.lock();
        at.retain(|i, t| Some(*i) != old && now.saturating_duration_since(*t) < FRESH);
        at.insert(id, now);
    }

    /// The owner keeps a key from before the account.
    pub(crate) fn keep(&self, id: u32) -> Result<(), AppError> {
        let name = self.edit(|s| {
            let c = s.clients.iter_mut().find(|c| c.id == id && c.undecided);
            let c = c.ok_or_else(|| AppError::NotFound("unknown browser or key".into()))?;
            c.undecided = false;
            Ok(c.name.clone())
        })?;
        self.log("API key kept", &name);
        Ok(())
    }

    pub(crate) fn remove(&self, id: u32) -> Result<(), AppError> {
        let gone = self.edit(|s| {
            s.take(id)
                .ok_or_else(|| AppError::NotFound("unknown browser or key".into()))
        })?;
        let action = match gone.kind {
            Kind::Device => "signed out",
            Kind::Screen => "screen removed",
            Kind::Key => "API key removed",
        };
        self.log(action, &gone.name);
        Ok(())
    }

    // ------------------------------ Screens ------------------------------

    /// Code to display, its lifetime, and the cookie for the browser.
    pub(crate) fn screen_begin(
        &self,
        ip: IpAddr,
    ) -> Result<(String, Duration, Option<HeaderValue>), AppError> {
        if self.state() != State::Account {
            let first = "Create your PiDash account first.";
            return Err(AppError::Conflict(first.into()));
        }
        let (code, secret) = self.screens.lock().begin(ip, Instant::now())?;
        let cookie = cookie(SCREEN_COOKIE, &secret, screens::TTL.as_secs(), "Strict");
        Ok((code, screens::TTL, cookie))
    }

    /// Pairing state of this browser; once confirmed, with its session cookie.
    pub(crate) fn screen_state(
        &self,
        ip: IpAddr,
        headers: &HeaderMap,
    ) -> (&'static str, Option<HeaderValue>) {
        for secret in cookies(headers, SCREEN_COOKIE) {
            // The waiting ones first: the confirmation may arrive in between.
            if self.screens.lock().waits(secret, ip, Instant::now()) {
                return ("waiting", None);
            }
            let paired = self.find(&hash(secret));
            if paired.is_some_and(|c| c.kind == Kind::Screen && c.addr == Some(ip)) {
                return ("ok", session_cookie(secret));
            }
        }
        ("expired", None)
    }

    /// How many browsers are showing a code. Only the number: the code itself is on the screen.
    pub(crate) fn screens_waiting(&self) -> usize {
        self.screens.lock().count(Instant::now())
    }

    /// The owner confirms a code. `Ok(false)`: too many wrong ones.
    pub(crate) fn screen_confirm(
        &self,
        ip: IpAddr,
        code: &str,
        name: &str,
    ) -> Result<bool, AppError> {
        let now = Instant::now();
        if !self.code_tries.lock().take(ip, now) {
            return Ok(false);
        }
        let name = clean_name(name);
        // Hold the lock to the end: the browser polls and must not see the entry as gone.
        let mut screens = self.screens.lock();
        let (hash, addr) = screens.take(code, now).ok_or_else(|| {
            AppError::NotFound("This code is wrong or no longer valid. Check the screen.".into())
        })?;
        self.edit(|s| s.add(Kind::Screen, &name, hash, Some(addr)))?;
        drop(screens);
        self.code_tries.lock().clear(ip);
        self.log("screen added", &name);
        Ok(true)
    }

    // ------------------------------ History ------------------------------

    pub(crate) fn log(&self, action: &str, detail: &str) {
        self.event(action, detail, "ok");
    }

    fn event(&self, action: &str, detail: &str, result: &str) {
        let detail = (!detail.is_empty()).then_some(detail);
        db::log_event(
            &self.db,
            "manual",
            "system",
            action,
            detail,
            Some(result),
            "intern",
        );
    }
}

// ------------------------------ Helpers ------------------------------

fn changed() -> AppError {
    AppError::Conflict("The account was changed in the meantime. Please try again.".into())
}

/// Nobody may have changed the password while the hash was being computed.
fn same_account(s: &Stored, salt: &[u8; 16]) -> Result<(), AppError> {
    let same = s.owner.as_ref().is_some_and(|a| a.salt == *salt);
    same.then_some(()).ok_or_else(changed)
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

fn to(url: &str) -> Box<Response> {
    Box::new(Redirect::to(url).into_response())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn hash(secret: &str) -> String {
    hex(ring::digest::digest(&ring::digest::SHA256, secret.as_bytes()).as_ref())
}

fn random<const N: usize>() -> Result<[u8; N], AppError> {
    let mut b = [0u8; N];
    SystemRandom::new()
        .fill(&mut b)
        .map_err(|_| AppError::Internal("no randomness from the system".into()))?;
    Ok(b)
}

fn unix() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |d| d.as_secs())
}

fn random_hex() -> Result<String, AppError> {
    Ok(hex(&random::<32>()?))
}

/// Display name: one line, at most [`MAX_NAME`] characters.
fn clean_name(name: &str) -> String {
    let one_line = name.replace(|c: char| c.is_control(), " ");
    let short: String = one_line.trim().chars().take(MAX_NAME).collect();
    if short.is_empty() {
        "Unnamed".into()
    } else {
        short
    }
}

/// Name for the list of browsers, e.g. "Chrome on Android".
pub(crate) fn browser_name(headers: &HeaderMap) -> String {
    let ua = headers.get(header::USER_AGENT);
    let ua = ua.and_then(|v| v.to_str().ok()).unwrap_or("");
    let first = |list: &[(&str, &'static str)]| {
        let hit = list.iter().find(|(mark, _)| ua.contains(mark));
        hit.map(|(_, name)| *name)
    };
    // The order matters: almost every browser also calls itself Chrome or Safari.
    let browser = first(&[
        ("Edg", "Edge"),
        ("Firefox", "Firefox"),
        ("FxiOS", "Firefox"),
        ("Chrome", "Chrome"),
        ("CriOS", "Chrome"),
        ("Safari", "Safari"),
    ]);
    let system = first(&[
        ("iPhone", "iPhone"),
        ("iPad", "iPad"),
        ("Android", "Android"),
        ("Windows", "Windows"),
        ("Mac OS", "Mac"),
        ("Linux", "Linux"),
    ]);
    match (browser, system) {
        (Some(b), Some(s)) => format!("{b} on {s}"),
        (one, other) => one.or(other).unwrap_or("Browser").into(),
    }
}

/// Whether this browser shows the wall display or is waiting to be paired. Only for sending it to
/// the right page: whether the cookie is valid is checked by [`Gate`].
pub(crate) fn has_screen_cookie(headers: &HeaderMap) -> bool {
    cookies(headers, SCREEN_COOKIE).next().is_some()
}

/// All values of the cookie `name` (it can occur more than once).
fn cookies<'h>(headers: &'h HeaderMap, name: &'h str) -> impl Iterator<Item = &'h str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(move |p| p.trim().strip_prefix(name)?.strip_prefix('='))
}

fn to_json(s: &Stored) -> Result<String, AppError> {
    serde_json::to_string(s).map_err(|e| AppError::Internal(format!("kv {KV_KEY}: {e}")))
}

fn parse(raw: Option<String>) -> Result<Stored, AppError> {
    let Some(raw) = raw else {
        return Ok(Stored::default());
    };
    let mut s: Stored =
        serde_json::from_str(&raw).map_err(|e| AppError::Internal(format!("kv {KV_KEY}: {e}")))?;
    // Done here because every way to storing passes through here, including `pidash key` before the
    // first start. Until then the same data always gives the same result. It must come before the
    // browsers are filtered, because they are the reference.
    s.doubt_old_keys();
    // Browsers from 0.10.1 have no address and are therefore no longer valid.
    s.clients
        .retain(|c| c.kind == Kind::Key || c.addr.is_some());
    Ok(s)
}

fn write(conn: &rusqlite::Connection, s: &Stored) -> rusqlite::Result<()> {
    if let Ok(json) = to_json(s) {
        let sql = "INSERT OR REPLACE INTO kv(key,value) VALUES(?1,?2)";
        conn.execute(sql, [KV_KEY, &json])?;
    }
    Ok(())
}

/// New database: no wall display is running yet that would have to keep working without an account.
pub(crate) fn new_database(conn: &rusqlite::Connection) -> rusqlite::Result<()> {
    let s = Stored {
        closed: true,
        ..Stored::default()
    };
    write(conn, &s)
}

/// In-memory replacement while the database is unusable: nobody knows whether there is an account, and
/// a new one would be gone after the restart.
pub(crate) fn locked_database(conn: &rusqlite::Connection) -> rusqlite::Result<()> {
    let s = Stored {
        enabled: true,
        ..Stored::default()
    };
    write(conn, &s)
}

/// After a repair from a backup: whatever was signed out since then must not become valid again.
/// Browsers and screens sign in again; the owner reviews the keys (notice in `db/open.rs`), otherwise
/// all devices would stop working. If the backup has no account, one may have been created since: then
/// displaying stays locked as well.
pub(crate) fn after_repair(conn: &rusqlite::Connection) -> rusqlite::Result<()> {
    use rusqlite::OptionalExtension;
    let read = "SELECT value FROM kv WHERE key=?1";
    let raw: Option<String> = conn.query_row(read, [KV_KEY], |r| r.get(0)).optional()?;
    // Unreadable stays unreadable, so locked.
    let Ok(mut s) = parse(raw) else {
        return Ok(());
    };
    s.sign_out_all();
    s.closed = true;
    write(conn, &s)
}

/// Unreadable = locked; `edit` then does not overwrite the stored state.
fn load(db: &Db) -> Stored {
    let read = db::try_kv_get(db, KV_KEY)
        .map_err(AppError::from)
        .and_then(parse);
    read.unwrap_or_else(|e| {
        tracing::error!(error = %e, "Sign-in data is unreadable");
        Stored {
            enabled: true,
            ..Stored::default()
        }
    })
}

#[cfg(test)]
pub(crate) mod tests;
