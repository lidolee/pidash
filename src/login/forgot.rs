//! "Forgot your password?": the device shows a one-time code on its own screen, and whoever enters it
//! sets a new password. The code proves the same as the one for the first account ([`super::setup`]):
//! being in front of the device. SECURITY.md describes what that means for guests.
//!
//! Anyone in the home network may ask for a code, so asking changes nothing by itself: the password
//! stays valid until the code is used, and the event log names the address that asked.

use std::net::IpAddr;
use std::time::{Duration, Instant};

use axum::http::StatusCode;

use super::account::Account;
use super::clients::Kind;
use super::password::{changed, Denied};
use super::secret::{hash, random_hex};
use super::shown_code::{ShownCode, TTL};
use super::stored::State;
use super::tries::Tries;
use super::Gate;
use crate::error::AppError;

/// Wrong codes across all addresses. Fewer than for the first account, because this code can be asked
/// for at any time: with one code in ten minutes, a guesser hits once in about 70,000 days, and the code
/// is on the screen all that time.
type Code = ShownCode<10>;

/// The device's own screen asks every few seconds. Silent for this long, it is off or not there.
const SCREEN_SILENT: Duration = Duration::from_secs(30);

/// Why there is no code to show.
#[derive(Debug, PartialEq)]
enum NoCode {
    Screen,
    /// The last one was used up by wrong guesses less than [`TTL`] ago.
    Later,
}

impl From<NoCode> for Denied {
    fn from(none: NoCode) -> Self {
        let error = match none {
            // Whether there is one at all, nobody knows: only that none has asked.
            NoCode::Screen => AppError::Conflict(
                "PiDash finds no screen connected to the device, and only there may it show the \
                 code. Connect a TV or monitor and turn it on. Then unplug the device, plug it in \
                 again and try again in a few minutes."
                    .into(),
            ),
            // Not [`Denied::Later`]: whoever asks here need not have tried anything.
            NoCode::Later => AppError::coded(
                StatusCode::TOO_MANY_REQUESTS,
                "forgot_later",
                "The code was entered wrong too often. There is a new one in ten minutes at the \
                 latest.",
            ),
        };
        Denied::Error(error)
    }
}

/// In memory only: after a restart one asks again.
#[derive(Default)]
pub(super) struct Forgot {
    code: Code,
    /// When the last code was made; `None` once it has been used.
    made: Option<Instant>,
    /// When the device's own screen last asked for a code to show.
    screen: Option<Instant>,
    /// Separate from failed sign-ins: those are how one gets here.
    tries: Tries,
}

impl Forgot {
    /// Makes sure that a code is on the screen; `true` if it is a new one.
    fn ask(&mut self, now: Instant) -> Result<Result<bool, NoCode>, AppError> {
        let within =
            |at: Option<Instant>, time| at.is_some_and(|t| now.saturating_duration_since(t) < time);
        if !within(self.screen, SCREEN_SILENT) {
            return Ok(Err(NoCode::Screen));
        }
        if self.code.current(now).is_some() {
            return Ok(Ok(false));
        }
        if within(self.made, TTL) {
            return Ok(Err(NoCode::Later));
        }
        self.code.show(now)?;
        self.made = Some(now);
        Ok(Ok(true))
    }

    /// Uses the code up; `false` if someone else was faster or it has expired.
    fn redeem(&mut self, code: &str, now: Instant) -> bool {
        let right = self.code.check(code, now);
        if right {
            self.code.done();
            self.made = None;
        }
        right
    }
}

impl Gate {
    /// The code to show right now. Only for the device's own screen, whose question also tells that
    /// it is there.
    pub(crate) fn forgot_code(&self) -> Option<String> {
        let now = Instant::now();
        let mut forgot = self.forgot.lock();
        forgot.screen = Some(now);
        forgot.code.current(now).map(String::from)
    }

    /// Someone forgot the password: the code appears on the device's own screen.
    pub(crate) fn forgot(&self, ip: IpAddr) -> Result<(), Denied> {
        self.has_account()?;
        let asked = self.forgot.lock().ask(Instant::now())?;
        match asked {
            Ok(true) => self.log("password code shown", &ip.to_string()),
            Ok(false) => {}
            Err(none) => return Err(none.into()),
        }
        Ok(())
    }

    /// Sets a new password with the code from the screen and signs the browser in. All other browsers
    /// are signed out; screens, keys and calendars stay.
    pub(crate) fn reset_password(
        &self,
        ip: IpAddr,
        code: &str,
        password: &str,
        browser: &str,
    ) -> Result<String, Denied> {
        let user = self.has_account()?;
        let now = Instant::now();
        {
            let mut forgot = self.forgot.lock();
            if !forgot.tries.take(ip, now) {
                return Err(Denied::Later);
            }
            if !forgot.code.check(code, now) {
                drop(forgot);
                self.event("password not reset", &ip.to_string(), "error");
                return Err(Denied::Wrong);
            }
            // The code is right: a password that is too short does not count as a failed attempt.
            forgot.tries.clear(ip);
        }
        let account = Account::new(&user, password)?;
        let secret = random_hex()?;
        if !self.forgot.lock().redeem(code, Instant::now()) {
            return Err(Denied::Wrong);
        }
        let id = self.edit(|s| {
            // `pidash login-reset` may have removed the account in the meantime.
            if s.user() != Some(user.as_str()) {
                return Err(changed());
            }
            s.account = None;
            s.owner = Some(account);
            s.clients.retain(|c| c.kind != Kind::Device);
            s.add(Kind::Device, browser, hash(&secret), Some(ip))
        })?;
        self.now_fresh(id, None);
        self.tries.lock().clear(ip);
        self.log("password reset", &format!("{browser} ({ip})"));
        Ok(secret)
    }

    /// The user name, if there is an account whose password can be forgotten.
    fn has_account(&self) -> Result<String, AppError> {
        let user = self.user().filter(|_| self.state() == State::Account);
        let none = "There is no account to sign in to.";
        user.ok_or_else(|| AppError::Conflict(none.into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_code_in_ten_minutes_and_only_with_a_screen() {
        let t = Instant::now();
        let mut f = Forgot::default();
        assert_eq!(f.ask(t).unwrap(), Err(NoCode::Screen));
        f.screen = Some(t);
        assert_eq!(f.ask(t).unwrap(), Ok(true));
        assert_eq!(f.ask(t).unwrap(), Ok(false), "the same code");
        assert_eq!(f.ask(t + SCREEN_SILENT).unwrap(), Err(NoCode::Screen));

        // Guessed at until it is gone: no fresh code to go on guessing.
        for _ in 0..10 {
            assert!(!f.redeem("x", t));
        }
        assert_eq!(f.code.current(t), None);
        assert_eq!(f.ask(t).unwrap(), Err(NoCode::Later));
        f.screen = Some(t + TTL);
        assert_eq!(f.ask(t + TTL).unwrap(), Ok(true));

        // Used: works once, and the next one need not wait.
        let code = f.code.current(t + TTL).unwrap().to_string();
        assert!(f.redeem(&code, t + TTL));
        assert!(!f.redeem(&code, t + TTL));
        assert_eq!(f.ask(t + TTL).unwrap(), Ok(true));
    }
}
