//! What the sign-in keeps: ONE JSON value in `kv` with the account and the list of browsers, screens and
//! keys. It is read and written here, by the service ([`Gate::edit`]), by [`super::cli`] and when a
//! database is created or repaired. The service checks requests against its copy in memory. Whether
//! something may be changed is decided by the callers.

use std::net::IpAddr;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::account::{Account, OldAccount};
use super::clients::{Client, Kind};
use super::Gate;
use crate::db::{self, Db};
use crate::error::AppError;

/// The name is older than the sign-in; backups leave out exactly this value.
pub(super) const KV_KEY: &str = "pairing";
const MAX_CLIENTS: usize = 50;
/// The shortest interval for checking whether [`super::cli`] changed something.
pub(super) const RELOAD_EVERY: Duration = Duration::from_secs(2);

/// Version 0.10.1 reads the same value: it sees `enabled` (and stays locked after a rollback), its own
/// account and the keys. That is why the new account is not in `account`, and why screens are kept
/// separately: 0.10.1 does not know their kind.
#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Stored {
    /// Was there ever an account? Then only `pidash login-reset` clears the way for a new one.
    pub enabled: bool,
    pub last_id: u32,
    pub clients: Vec<Client>,
    #[serde(default)]
    pub screens: Vec<Client>,
    #[serde(default)]
    pub owner: Option<Account>,
    /// Account from 0.10.1, until the first sign-in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<OldAccount>,
    /// Before the first account, displaying is locked as well. If the value is missing, the device
    /// was already in use without an account.
    #[serde(default)]
    pub closed: bool,
    /// Were the keys from before the account sorted out ([`Stored::doubt_old_keys`])? 0.10.1 does not
    /// know this value: if it writes after a rollback, the question is asked again.
    #[serde(default)]
    pub keys_checked: bool,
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
    /// There may have been an account: only `pidash login-reset` clears the way for a new one.
    pub(super) fn locked() -> Self {
        Stored {
            enabled: true,
            ..Stored::default()
        }
    }

    pub(super) fn state(&self) -> State {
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

    pub(super) fn user(&self) -> Option<&str> {
        let old = self.account.as_ref().map(|a| a.user.as_str());
        self.owner.as_ref().map(|a| a.user.as_str()).or(old)
    }

    /// Signs everyone out; the account and API keys stay.
    pub(super) fn sign_out_all(&mut self) {
        self.screens.clear();
        self.clients.retain(|c| c.kind == Kind::Key);
    }

    pub(super) fn all(&self) -> impl Iterator<Item = &Client> {
        self.clients.iter().chain(&self.screens)
    }

    pub(super) fn take(&mut self, id: u32) -> Option<Client> {
        let gone = self.all().find(|c| c.id == id).cloned();
        self.clients.retain(|c| c.id != id);
        self.screens.retain(|c| c.id != id);
        gone
    }

    pub(super) fn add(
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

pub(super) fn to_json(s: &Stored) -> Result<String, AppError> {
    serde_json::to_string(s).map_err(|e| AppError::Internal(format!("kv {KV_KEY}: {e}")))
}

pub(super) fn parse(raw: Option<String>) -> Result<Stored, AppError> {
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

pub(super) fn write(conn: &rusqlite::Connection, s: &Stored) -> rusqlite::Result<()> {
    if let Ok(json) = to_json(s) {
        let sql = "INSERT OR REPLACE INTO kv(key,value) VALUES(?1,?2)";
        conn.execute(sql, [KV_KEY, &json])?;
    }
    Ok(())
}

/// Unreadable = locked; `edit` then does not overwrite the stored state.
pub(super) fn load(db: &Db) -> Stored {
    let read = db::try_kv_get(db, KV_KEY)
        .map_err(AppError::from)
        .and_then(parse);
    read.unwrap_or_else(|e| {
        tracing::error!(error = %e, "Sign-in data is unreadable");
        Stored::locked()
    })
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
    write(conn, &Stored::locked())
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

impl Gate {
    /// Picks up what [`super::cli`] changed in another process. If the database does not answer, the last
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
                self.keep_extensions(&stored);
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
    pub(super) fn edit<T>(
        &self,
        f: impl FnOnce(&mut Stored) -> Result<T, AppError>,
    ) -> Result<T, AppError> {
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
            self.keep_extensions(&cache);
        }
        out.unwrap_or_else(|| Err(AppError::Internal("kv pairing: not executed".into())))
    }
}
