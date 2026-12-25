//! Sign-in: who may see and control PiDash. There is one account per device, with a user name and
//! a password. The first one is created by whoever knows the code shown on the device.
//!
//! The rules:
//! - Everything needs credentials, including reads and files. New routes are therefore protected
//!   by default; only what is needed to sign in is open ([`is_open`]).
//! - The owner's browser (cookie): everything. A paired screen (cookie): display only. API keys and
//!   `PIDASH_API_TOKEN` (bearer): control, but not manage, and only while there is an account.
//! - If the device was in use before accounts existed, its wall displays keep working until one is
//!   created ([`State::Setup`]). The call to prayer never depends on signing in.
//! - PiDash runs over http in the home network, which can be sniffed. A cookie is therefore only
//!   valid from the address it was issued to; otherwise sign in again.
//! - The frame around Sunrise TV (extensions/sunrise-tv) gets no cookie. It uses the token derived from one,
//!   [`Gate::frame_token`], with the rights of a screen.
//! - Management happens on the device ([`cli`]): `pidash key` for API keys, `pidash login-reset`
//!   forgets the account, browsers, screens and keys. Only the latter clears the way for a new
//!   account: if the account is lost in any other way, PiDash stays locked ([`State::Locked`]).
//!
//! The way of a request: [`crate::web::csrf_guard`] asks [`check`], which finds out who is asking
//! ([`credentials`]) and looks up what they may do ([`rules`]). The ways to get access: [`setup`],
//! [`password`] and [`forgot`] for the owner, [`screens`] and [`own_screen`] for a wall display, [`cli`]
//! for a key. [`stored`] keeps the
//! result, [`clients`] is the list of it. This file only holds the [`Gate`] they all work on.

mod account;
mod check;
pub(crate) mod cli;
mod clients;
mod cookies;
mod credentials;
mod extensions;
pub(crate) mod flow;
mod forgot;
mod own_screen;
mod password;
mod rules;
mod run_as;
mod screens;
mod secret;
mod setup;
mod shown_code;
mod stored;
mod tries;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::{Mutex, RwLock};
use tokio::sync::Semaphore;

use crate::db::{self, Db};
use crate::error::AppError;
use crate::google::Google;
use crate::request::RequestPolicy;
pub(crate) use check::no_remote_access;
pub(crate) use clients::{browser_name, Client, Kind};
pub(crate) use cookies::{has_screen_cookie, no_session, session_cookie, with_cookies};
pub(crate) use credentials::{Caller, Pass};
pub use extensions::Extensions;
use flow::Flows;
use forgot::Forgot;
use own_screen::OwnScreen;
pub(crate) use password::Denied;
#[cfg(test)]
pub(crate) use rules::who_may;
pub(crate) use rules::{is_control_page, is_open};
use screens::Screens;
use setup::Setup;
use stored::Stored;
pub(crate) use stored::{after_repair, locked_database, new_database, State};
use tries::Tries;

/// How often an open event stream checks whether its session is still valid.
const STREAM_CHECK: Duration = Duration::from_millis(if cfg!(test) { 20 } else { 10_000 });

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
    forgot: Mutex<Forgot>,
    own_screen: Mutex<OwnScreen>,
    /// At most two passwords are hashed at once: memory and CPU belong to the wall display.
    pub hashing: Arc<Semaphore>,
    /// When the password was last entered in a session. In memory only: after a restart no session
    /// is fresh.
    signed_in: Mutex<HashMap<u32, Instant>>,
    /// The session that created the account, and when ([`Gate::is_setting_up`]).
    founder: Mutex<Option<(u32, Instant)>>,
    forget: Forget,
    /// Told the language in which the first account was created ([`crate::wall_language`]).
    wall_language: Box<dyn Fn(&str) + Send + Sync>,
    /// Shared with the list of problems.
    extensions: Arc<Extensions>,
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
        let s = state.clone();
        Gate {
            extensions: state.infra.extensions.clone(),
            wall_language: Box::new(move |lang| crate::wall_language::adopt(&s, lang)),
            ..Self::new(state.db.clone(), policy, google, forget)
        }
    }

    fn new(db: Db, policy: Arc<RequestPolicy>, google: Arc<Google>, forget: Forget) -> Self {
        let stored = stored::load(&db);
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
            forgot: Mutex::default(),
            own_screen: Mutex::default(),
            hashing: Arc::new(Semaphore::new(2)),
            signed_in: Mutex::default(),
            founder: Mutex::default(),
            forget,
            wall_language: Box::new(|_| ()),
            extensions: Arc::default(),
        }
    }

    pub(crate) fn state(&self) -> State {
        self.stored.read().state()
    }

    pub(crate) fn user(&self) -> Option<String> {
        self.stored.read().user().map(String::from)
    }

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

#[cfg(test)]
pub(crate) mod tests;
