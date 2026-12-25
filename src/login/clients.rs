//! The browsers, screens and keys that have access: what is known of each, how long it lasts, its name,
//! and the list from which the owner removes them. How one proves who it is: [`super::credentials`].

use std::net::IpAddr;

use axum::http::{header, HeaderMap};
use serde::{Deserialize, Serialize};

use super::Gate;
use crate::db;
use crate::error::AppError;

pub(super) const DAY: i64 = 86_400;
/// The longest lifetime browsers accept; renewed on use.
pub(super) const COOKIE_DAYS: i64 = 400;
/// After this the owner must sign in again, even when using PiDash every day.
const DEVICE_DAYS: i64 = 400;
/// An unused browser expires earlier.
const DEVICE_IDLE_DAYS: i64 = 90;
const MAX_NAME: usize = 40;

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
    pub(super) hash: String,
    pub created: i64,
    pub last_used: i64,
    /// Only valid from here; `None` for keys.
    #[serde(default)]
    pub(super) addr: Option<IpAddr>,
    /// A key that is or may be older than the account: in 0.10.1 anyone in the home network could
    /// create one before the account existed. It is only valid once the owner keeps it
    /// ([`super::Gate::keep`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub undecided: bool,
}

impl Client {
    pub(super) fn expired(&self, now: i64) -> bool {
        let idle = now - self.last_used;
        match self.kind {
            Kind::Key => false,
            Kind::Screen => idle > COOKIE_DAYS * DAY,
            Kind::Device => idle > DEVICE_IDLE_DAYS * DAY || now - self.created > DEVICE_DAYS * DAY,
        }
    }
}

impl Gate {
    pub(crate) fn clients(&self) -> Vec<Client> {
        let now = db::now();
        let stored = self.stored.read();
        stored.all().filter(|c| !c.expired(now)).cloned().collect()
    }

    /// Are keys from before the account waiting for the owner?
    pub(crate) fn keys_waiting(&self) -> bool {
        self.stored.read().clients.iter().any(|c| c.undecided)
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
}

/// Display name: one line, at most [`MAX_NAME`] characters.
pub(super) fn clean_name(name: &str) -> String {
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
