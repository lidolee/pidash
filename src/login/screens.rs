//! "Use as a screen": a browser without a sign-in shows a short code and the owner confirms it. After
//! that, the secret the browser already has is a session that may only display.

use std::net::IpAddr;
use std::time::{Duration, Instant};

use axum::http::{HeaderMap, HeaderValue, StatusCode};

use super::clients::{clean_name, Kind};
use super::cookies::{cookie, cookies, session_cookie, SCREEN_COOKIE};
use super::secret::{hash, random, random_hex};
use super::stored::State;
use super::Gate;
use crate::error::AppError;

const TTL: Duration = Duration::from_secs(600);
/// One device cannot displace the codes of others.
const PER_IP: usize = 3;
/// Few, otherwise a typo by the owner could easily hit someone else's code.
const TOTAL: usize = 50;
/// How long the only code of an address is safe from other addresses, so that the owner can type it:
/// a device with more than [`TOTAL`] addresses would otherwise displace every new one at once. An
/// address with several codes loses its oldest first, at any age.
const SAFE: Duration = Duration::from_secs(120);

struct Waiting {
    /// Six digits.
    code: String,
    /// Hash of the secret in the browser: the code is only valid for that browser.
    hash: String,
    ip: IpAddr,
    at: Instant,
}

/// Browsers waiting for the owner.
#[derive(Default)]
pub(super) struct Screens(Vec<Waiting>);

impl Screens {
    fn tidy(&mut self, now: Instant) {
        self.0.retain(|w| now.saturating_duration_since(w.at) < TTL);
    }

    /// A new code and the secret for the browser.
    pub(super) fn begin(&mut self, ip: IpAddr, now: Instant) -> Result<(String, String), AppError> {
        self.tidy(now);
        if self.0.iter().filter(|w| w.ip == ip).count() >= PER_IP {
            // The oldest from the same address makes room.
            if let Some(i) = self.0.iter().position(|w| w.ip == ip) {
                self.0.remove(i);
            }
        } else if self.0.len() >= TOTAL {
            self.make_room(now)?;
        }
        let code = loop {
            let code = format!("{:06}", u32::from_be_bytes(random()?) % 1_000_000);
            if self.0.iter().all(|w| w.code != code) {
                break code;
            }
        };
        let secret = random_hex()?;
        self.0.push(Waiting {
            code: code.clone(),
            hash: hash(&secret),
            ip,
            at: now,
        });
        Ok((code, secret))
    }

    /// Removes the oldest code from the address with the most: whoever requests many displaces their
    /// own. If every address has only one, a code the owner may be typing right now stays.
    fn make_room(&mut self, now: Instant) -> Result<(), AppError> {
        let count = |ip| self.0.iter().filter(|w| w.ip == ip).count();
        let most = self.0.iter().map(|w| count(w.ip)).max().unwrap_or(0);
        let oldest = self.0.iter().position(|w| count(w.ip) == most);
        let goes = oldest.filter(|i| {
            let age = now.saturating_duration_since(self.0[*i].at);
            most > 1 || age >= SAFE
        });
        let i = goes.ok_or_else(|| {
            AppError::coded(
                StatusCode::TOO_MANY_REQUESTS,
                "too_many_screens",
                "Too many screens are waiting for a code. PiDash tries again by itself.",
            )
        })?;
        self.0.remove(i);
        Ok(())
    }

    pub(super) fn waits(&mut self, secret: &str, ip: IpAddr, now: Instant) -> bool {
        self.tidy(now);
        let given = hash(secret);
        self.0.iter().any(|w| w.hash == given && w.ip == ip)
    }

    /// How many are waiting right now.
    pub(super) fn count(&mut self, now: Instant) -> usize {
        self.tidy(now);
        self.0.len()
    }

    /// Hash of the secret for `code` and the address that received it; this uses up the code.
    pub(super) fn take(&mut self, code: &str, now: Instant) -> Option<(String, IpAddr)> {
        self.tidy(now);
        let code: String = code.chars().filter(char::is_ascii_digit).collect();
        let i = self.0.iter().position(|w| w.code == code)?;
        let w = self.0.remove(i);
        Some((w.hash, w.ip))
    }
}

impl Gate {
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
        let cookie = cookie(SCREEN_COOKIE, &secret, TTL.as_secs(), "Strict");
        Ok((code, TTL, cookie))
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
        if !self.code_tries.lock().take(ip, Instant::now()) {
            return Ok(false);
        }
        self.pair(code, name)?;
        self.code_tries.lock().clear(ip);
        Ok(true)
    }

    /// Turns the browser that shows `code` into a screen.
    pub(super) fn pair(&self, code: &str, name: &str) -> Result<(), AppError> {
        let name = clean_name(name);
        // Hold the lock to the end: the browser polls and must not see the entry as gone.
        let mut screens = self.screens.lock();
        let (hash, addr) = screens.take(code, Instant::now()).ok_or_else(|| {
            AppError::NotFound("This code is wrong or no longer valid. Check the screen.".into())
        })?;
        self.edit(|s| s.add(Kind::Screen, &name, hash, Some(addr)))?;
        drop(screens);
        self.log("screen added", &name);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_works_once_for_ten_minutes_and_a_device_displaces_no_others() {
        let ip = |n| IpAddr::from([10, 0, 0, n]);
        let t = Instant::now();
        let mut s = Screens::default();
        let (code, secret) = s.begin(ip(1), t).unwrap();
        for _ in 0..500 {
            s.begin(ip(2), t).unwrap();
        }
        assert_eq!(s.0.len(), 1 + PER_IP);
        assert!(s.waits(&secret, ip(1), t) && !s.waits("", ip(1), t));
        assert!(!s.waits(&secret, ip(2), t), "sniffed");
        // The way someone would type it.
        let typed = format!("{} {}", &code[..3], &code[3..]);
        assert_eq!(s.take(&typed, t), Some((hash(&secret), ip(1))));
        assert!(s.take(&typed, t).is_none() && !s.waits(&secret, ip(1), t));
        let (code, _) = s.begin(ip(1), t).unwrap();
        assert!(s.take(&code, t + TTL).is_none());
    }

    /// A device with as many addresses as it likes: the code on the wall stays long enough to be typed.
    #[test]
    fn more_addresses_than_places_do_not_displace_a_fresh_code() {
        let ip = |n| IpAddr::from([10, 0, 0, n]);
        let t = Instant::now();
        let mut s = Screens::default();
        let (_, first) = s.begin(ip(200), t).unwrap();
        for n in 1..TOTAL as u8 {
            s.begin(ip(n), t).unwrap();
        }
        let just_before = t + SAFE - Duration::from_secs(1);
        let refused = s.begin(ip(201), just_before).unwrap_err();
        assert_eq!(refused.status(), StatusCode::TOO_MANY_REQUESTS);
        assert!(s.waits(&first, ip(200), just_before));
        // The others do not hold their places for the whole ten minutes either.
        let (_, late) = s.begin(ip(201), t + SAFE).unwrap();
        assert_eq!(s.0.len(), TOTAL);
        assert!(s.waits(&late, ip(201), t + SAFE));
    }

    /// Many codes from the same addresses cannot keep anyone from pairing.
    #[test]
    fn full_list_displaces_the_address_with_the_most_codes() {
        let ip = |n| IpAddr::from([10, 0, 0, n]);
        let t = Instant::now();
        let mut s = Screens::default();
        let (_, first) = s.begin(ip(200), t).unwrap();
        for n in 0..100 {
            s.begin(ip(n % 25), t).unwrap();
        }
        assert_eq!(s.0.len(), TOTAL);
        let (_, late) = s.begin(ip(201), t).unwrap();
        assert_eq!(s.0.len(), TOTAL);
        assert!(s.waits(&first, ip(200), t) && s.waits(&late, ip(201), t));
    }
}
