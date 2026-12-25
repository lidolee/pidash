//! The way to Google and back, bound to exactly one browser and this device.
//!
//! All of its state is in a cookie (5 min), so that flows that were begun take up no space here. The
//! cookie is signed with a key only this process knows; `state`, `nonce` and the PKCE verifier are
//! derived from its random secret.
//!
//! Google returns the one-time code through the page in `relay/`, and the address of the device is in
//! the `state`. Anyone able to swap that address would receive the owner's code and could redeem it
//! with a flow of their own begun here. That is why the address is also part of the PKCE verifier:
//! the page computes it for the address it sends the code to, this device for its own
//! ([`Flow::verifier`]). If the two do not match, Google rejects the code.

use std::collections::HashMap;
use std::net::IpAddr;
use std::time::{Duration, Instant};

use axum::http::{HeaderMap, HeaderValue};
use parking_lot::Mutex;
use ring::hmac;

use super::cookies::{cookie, cookies};
use super::secret::{hash, hex, random, random_hex};
use crate::db;
use crate::error::AppError;
use crate::google::{Client, Google};
use crate::request;

const TTL: Duration = Duration::from_secs(300);
const COOKIE: &str = "pidash_flow";

pub(crate) struct Flow {
    secret: String,
    /// The session that asked for it.
    pub session: u32,
    /// Address of this device as the browser uses it: `host[:port]`.
    pub host: String,
}

impl Flow {
    fn derive(&self, what: &str) -> String {
        hash(&format!("{what}:{}", self.secret))
    }

    /// Random value and target address; the page in `relay/` reads the latter after the `~`.
    pub(super) fn state(&self) -> String {
        format!("{}~{}", self.derive("state"), self.host)
    }

    pub(crate) fn nonce(&self) -> String {
        self.derive("nonce")
    }

    pub(crate) fn verifier(&self) -> String {
        verifier(&self.derive("seed"), &self.host)
    }

    /// This is where the consent begins.
    pub(crate) fn url(&self, client: &Client) -> String {
        let seed = self.derive("seed");
        Google::start_url(client, &self.state(), &self.nonce(), &seed)
    }
}

pub(crate) struct Flows {
    key: hmac::Key,
    /// Those already redeemed (`state`), until their cookie has expired anyway.
    used: Mutex<HashMap<String, Instant>>,
}

impl Flows {
    pub(super) fn new() -> Result<Self, AppError> {
        Ok(Self {
            key: hmac::Key::new(hmac::HMAC_SHA256, &random::<32>()?),
            used: Mutex::default(),
        })
    }

    /// Begins a flow for the client with the address `ip` and returns the cookie that carries it.
    pub(crate) fn begin(
        &self,
        client: &Client,
        ip: IpAddr,
        session: u32,
        host: &str,
    ) -> Result<(Flow, Option<HeaderValue>), AppError> {
        let flow = Flow {
            secret: random_hex()?,
            session,
            host: host.into(),
        };
        let at = db::now();
        let body = format!("{}|{at}|{session}|{host}", flow.secret);
        let mac = hex(hmac::sign(&self.key, &signed(&body, client, ip)).as_ref());
        let cookie = cookie(COOKIE, &format!("{body}|{mac}"), TTL.as_secs(), "Lax");
        Ok((flow, cookie))
    }

    /// Redeems the flow that `state` belongs to; each one only once.
    pub(crate) fn finish(
        &self,
        headers: &HeaderMap,
        client: &Client,
        ip: IpAddr,
        state: &str,
    ) -> Option<Flow> {
        let flow = cookies(headers, COOKIE).find_map(|v| {
            let flow = self.read(v, client, ip)?;
            request::ct_eq(flow.state().as_bytes(), state.as_bytes()).then_some(flow)
        })?;
        let now = Instant::now();
        let mut used = self.used.lock();
        // One extra minute, because the lifetime of the cookie follows the wall clock.
        used.retain(|_, t| now.saturating_duration_since(*t) < TTL + Duration::from_secs(60));
        used.insert(state.into(), now).is_none().then_some(flow)
    }

    fn read(&self, cookie: &str, client: &Client, ip: IpAddr) -> Option<Flow> {
        let (body, mac) = cookie.rsplit_once('|')?;
        let want = hmac::sign(&self.key, &signed(body, client, ip));
        if !request::ct_eq(hex(want.as_ref()).as_bytes(), mac.as_bytes()) {
            return None;
        }
        let parts: Vec<_> = body.split('|').collect();
        let [secret, at, session, host] = parts[..] else {
            return None;
        };
        let age = db::now() - at.parse::<i64>().ok()?;
        (0..TTL.as_secs() as i64).contains(&age).then_some(Flow {
            secret: secret.into(),
            session: session.parse().ok()?,
            host: host.into(),
        })
    }

    /// Deletes the cookie.
    pub(crate) fn over() -> Option<HeaderValue> {
        cookie(COOKIE, "", 0, "Lax")
    }
}

/// The same computation is in `relay/index.html`.
fn verifier(seed: &str, host: &str) -> String {
    hash(&format!("{seed}~{host}"))
}

/// The client file and the browser's address are part of it: if either changes, a flow that was begun
/// is no longer valid (http can be sniffed, and this makes a copied cookie worthless).
fn signed(body: &str, client: &Client, ip: IpAddr) -> Vec<u8> {
    format!("{}\n{ip}\n{body}", client.id).into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// relay/relay.test.js checks the same values.
    #[test]
    fn verifier_matches_the_one_from_the_relay_page() {
        let seed = "5".repeat(64);
        let want = "73a6cfb2d253c87e227fa05722673ae41e55db6526b949c0b1e0691db9674216";
        assert_eq!(verifier(&seed, "192.168.1.20"), want);
    }
}
