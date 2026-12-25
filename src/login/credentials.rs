//! Who sends a request: finds the browser, screen or key that a cookie or bearer belongs to, and tells
//! whether it is still valid. What the sender may then do is decided in [`super::check`].

use std::net::IpAddr;
use std::time::{Duration, Instant};

use axum::http::{HeaderMap, HeaderValue};
use ring::hmac;

use super::clients::{Client, Kind};
use super::cookies::{cookies, session_cookie, COOKIE};
use super::secret::{hash, hex};
use super::stored::State;
use super::Gate;
use crate::clock_trust::{self, ClockState};
use crate::db;
use crate::request;

/// Write "last used" once an hour at most (SD card).
pub(super) const TOUCH_SECS: i64 = 3600;
/// For this long after entering the password, sensitive actions are allowed ([`super::rules::needs_fresh`]).
pub(super) const FRESH: Duration = Duration::from_secs(15 * 60);
/// The longest a first setup counts as one ([`Gate::is_setting_up`]).
const SETTING_UP: Duration = Duration::from_secs(24 * 3600);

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

impl Gate {
    /// Valid bearer: an API key or `PIDASH_API_TOKEN`. Neither works without an account.
    pub(super) fn bearer(&self, headers: &HeaderMap) -> Option<Caller> {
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
    pub(super) fn browser(&self, ip: IpAddr, headers: &HeaderMap) -> Option<Pass> {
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

    pub(super) fn frame(&self, ip: IpAddr, headers: &HeaderMap) -> Option<Pass> {
        let given = request::bearer(headers)?;
        let id = given.split_once('.')?.0.parse().ok()?;
        let want = self.frame_token(id)?;
        let c = self.clients().into_iter().find(|c| c.id == id)?;
        let good = request::ct_eq(want.as_bytes(), given.as_bytes()) && c.addr == Some(ip);
        good.then(|| {
            self.touch(&c);
            self.extensions.proved(id);
            Caller::Screen(id).into()
        })
    }

    /// Token for the frame around Sunrise TV, where the browser sends no cookies. It is derived from
    /// the session `id`, so it ends with it, and it may only display.
    pub(crate) fn frame_token(&self, id: u32) -> Option<String> {
        let stored = self.stored.read();
        let c = stored.all().find(|c| c.id == id && c.kind != Kind::Key)?;
        let key = hmac::Key::new(hmac::HMAC_SHA256, c.hash.as_bytes());
        Some(format!("{id}.{}", hex(hmac::sign(&key, b"frame").as_ref())))
    }

    /// Valid entry for the hash of a secret. All entries are compared, in constant time.
    pub(super) fn find(&self, hash: &str) -> Option<Client> {
        let stored = self.stored.read();
        let hit = stored.all().fold(None, |hit, c| {
            match request::ct_eq(c.hash.as_bytes(), hash.as_bytes()) {
                true => Some(c),
                false => hit,
            }
        });
        hit.filter(|c| !c.expired(db::now())).cloned()
    }

    /// The owner's session in this browser, even if its address changed: the new sign-in replaces
    /// it.
    pub(crate) fn known(&self, headers: &HeaderMap) -> Option<u32> {
        let mut found = cookies(headers, COOKIE).filter_map(|t| self.find(&hash(t)));
        found.find(|c| c.kind == Kind::Device).map(|c| c.id)
    }

    pub(super) fn valid(&self, caller: Caller) -> bool {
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

    /// Is the session `id` of an owner's browser still valid?
    pub(crate) fn is_signed_in(&self, id: u32) -> bool {
        let clients = self.clients();
        let device = clients.iter().any(|c| c.id == id && c.kind == Kind::Device);
        device && self.valid(Caller::Device(id))
    }

    /// Was the password entered in this session within the last [`FRESH`]?
    pub(super) fn is_fresh(&self, id: u32) -> bool {
        let at = self.signed_in.lock().get(&id).copied();
        at.is_some_and(|t| t.elapsed() < FRESH)
    }

    /// Is `id` the session that created the account, still in its first setup? It pairs a screen without
    /// the password again: a setup takes longer than [`FRESH`], and the owner has only just chosen it.
    /// Not for a setup that was closed, finished or started once more.
    pub(super) fn is_setting_up(&self, id: u32) -> bool {
        let founder = *self.founder.lock();
        founder.is_some_and(|(f, at)| f == id && at.elapsed() < SETTING_UP)
            && crate::start::is_first_run(&self.db)
    }

    pub(super) fn now_fresh(&self, id: u32, old: Option<u32>) {
        let now = Instant::now();
        let mut at = self.signed_in.lock();
        at.retain(|i, t| Some(*i) != old && now.saturating_duration_since(*t) < FRESH);
        at.insert(id, now);
    }

    /// `true` if "last used" was due.
    fn touch(&self, c: &Client) -> bool {
        let now = db::now();
        let right = clock_trust::clock_state() != ClockState::Untrusted;
        if !touch_due(c.last_used, now, right) {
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
}

/// Must "last used" be written? Back in time only if the clock is `right`: otherwise it is the date
/// of a device without a hardware clock after a power failure, and the session would have expired
/// as soon as the clock is set.
pub(super) fn touch_due(last_used: i64, now: i64, right: bool) -> bool {
    let idle = now - last_used;
    idle >= TOUCH_SECS || (right && idle <= -TOUCH_SECS)
}
