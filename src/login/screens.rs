//! "Use as a screen": a browser without a sign-in shows a short code and the owner confirms it. After
//! that, the secret the browser already has is a session that may only display.

use std::net::IpAddr;
use std::time::{Duration, Instant};

use super::{hash, random, random_hex};
use crate::error::AppError;

pub(super) const TTL: Duration = Duration::from_secs(600);
/// One device cannot displace the codes of others.
const PER_IP: usize = 3;
/// Few, otherwise a typo by the owner could easily hit someone else's code.
const TOTAL: usize = 50;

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
            // The oldest from the address with the most: whoever requests many codes displaces their
            // own.
            let count = |ip| self.0.iter().filter(|w| w.ip == ip).count();
            let most = self.0.iter().map(|w| count(w.ip)).max();
            if let Some(i) = self.0.iter().position(|w| Some(count(w.ip)) == most) {
                self.0.remove(i);
            }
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

    /// Many addresses cannot keep anyone from pairing.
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
