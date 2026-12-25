//! Everything that takes the password: creating the account, signing in, changing the password and
//! entering it again. All of it is limited per address ([`super::tries`]) and slow: only call it through
//! `api::login::blocking`. The hash itself is computed in [`super::account`].

use std::net::IpAddr;
use std::time::Instant;

use super::account::{same_user, Account, OldAccount};
use super::clients::Kind;
use super::secret::{hash, random_hex};
use super::stored::{State, Stored};
use super::Gate;
use crate::error::AppError;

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

impl Gate {
    /// Creates the first account and signs the browser in. `lang`: language of the page.
    pub(crate) fn create(
        &self,
        ip: IpAddr,
        code: &str,
        (user, password): (&str, &str),
        browser: &str,
        lang: &str,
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
        self.expect_own_screen(lang);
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
        *self.founder.lock() = Some((id, now));
        crate::start::account_created(&self.db, self.keys_waiting());
        (self.wall_language)(lang);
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

    /// Password entered again: sensitive actions are allowed after this ([`super::rules::needs_fresh`]).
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
}

/// Nobody may have changed the password while the hash was being computed.
fn same_account(s: &Stored, salt: &[u8; 16]) -> Result<(), AppError> {
    let same = s.owner.as_ref().is_some_and(|a| a.salt == *salt);
    same.then_some(()).ok_or_else(changed)
}

pub(super) fn changed() -> AppError {
    AppError::Conflict("The account was changed in the meantime. Please try again.".into())
}
