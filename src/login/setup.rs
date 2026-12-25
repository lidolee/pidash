//! The code for the first account. It is only shown on the device itself (screen or `pidash
//! setup-code`): whoever knows it has access to the device. So nobody else in the home network can be
//! faster than the owner.

use std::time::{Duration, Instant};

use super::secret::random;
use super::stored::State;
use super::Gate;
use crate::error::AppError;
use crate::request;

const TTL: Duration = Duration::from_secs(600);
/// A few failed attempts do not use up the code: otherwise anyone in the home network could prevent the
/// setup with a single request. Guessing is held off by the length together with the limit per address
/// ([`super::tries`]): a whole /24 has 254 addresses with 5 attempts each, so 1270 in the 10 minutes a
/// code lives. With 100 million codes that succeeds once in about 79,000 cases.
const DIGITS: usize = 8;
/// Across all addresses: after this many wrong ones the code is gone, and the device shows a new one
/// the next time someone looks. So no code is tried more often than this, however many addresses the
/// guesser has and however long the device waits for its owner.
const MAX_WRONG: u32 = 200;

struct Code {
    digits: String,
    at: Instant,
    wrong: u32,
}

/// In memory only; created when someone looks at it on the device.
#[derive(Default)]
pub(super) struct Setup(Option<Code>);

impl Setup {
    fn current(&self, now: Instant) -> Option<&str> {
        let c = self.0.as_ref()?;
        (now.saturating_duration_since(c.at) < TTL).then_some(&c.digits)
    }

    /// To be shown on the device: the current code or a new one.
    pub(super) fn show(&mut self, now: Instant) -> Result<String, AppError> {
        if let Some(digits) = self.current(now) {
            return Ok(digits.into());
        }
        let n = u64::from_be_bytes(random()?) % 10u64.pow(DIGITS as u32);
        let digits = format!("{n:0DIGITS$}");
        self.0 = Some(Code {
            digits: digits.clone(),
            at: now,
            wrong: 0,
        });
        Ok(digits)
    }

    /// With or without spaces. The code stays valid until the account exists ([`Self::done`]) or
    /// until [`MAX_WRONG`] wrong ones were given.
    pub(super) fn check(&mut self, given: &str, now: Instant) -> bool {
        let given: String = given.chars().filter(char::is_ascii_digit).collect();
        let Some(code) = self.current(now) else {
            return false;
        };
        if request::ct_eq(code.as_bytes(), given.as_bytes()) {
            return true;
        }
        if let Some(c) = self.0.as_mut() {
            c.wrong += 1;
            if c.wrong >= MAX_WRONG {
                self.0 = None;
            }
        }
        false
    }

    pub(super) fn done(&mut self) {
        self.0 = None;
    }
}

impl Gate {
    /// The code for the first account, to be shown on the device; `None`: there already is one.
    pub(crate) fn setup_code(&self) -> Result<Option<String>, AppError> {
        match self.state() {
            State::Setup { .. } => self.setup.lock().show(Instant::now()).map(Some),
            _ => Ok(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_works_for_ten_minutes_even_after_failed_attempts() {
        let t = Instant::now();
        let mut s = Setup::default();
        assert!(!s.check("", t), "there is no code until it is shown");
        let code = s.show(t).unwrap();
        assert_eq!((code.len(), s.show(t).unwrap()), (8, code.clone()));
        for _ in 0..100 {
            assert!(!s.check("x", t));
        }
        assert!(s.check(&code, t));
        assert!(s.check(&format!("{} {}", &code[..4], &code[4..]), t));
        assert!(!s.check(&code[..6], t));
        assert!(!s.check(&code, t + TTL));
        let code = s.show(t + TTL).unwrap();
        s.done();
        assert!(!s.check(&code, t + TTL));
    }

    #[test]
    fn code_is_replaced_after_too_many_wrong_ones() {
        let t = Instant::now();
        let mut s = Setup::default();
        let code = s.show(t).unwrap();
        for _ in 0..MAX_WRONG - 1 {
            assert!(!s.check("00000000x", t));
        }
        assert_eq!(s.show(t).unwrap(), code, "still the same code");
        assert!(!s.check("x", t));
        assert!(!s.check(&code, t), "used up, even when it is right now");
        let new = s.show(t).unwrap();
        assert_ne!(new, code);
        assert!(s.check(&new, t), "the count starts again with the new code");
        // Without a code nothing is counted.
        let mut s = Setup::default();
        for _ in 0..MAX_WRONG * 2 {
            assert!(!s.check("x", t));
        }
        let code = s.show(t).unwrap();
        assert!(s.check(&code, t));
    }
}
