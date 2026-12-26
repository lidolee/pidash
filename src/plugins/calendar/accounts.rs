//! Calendars connected through the web UI: `calendar-accounts.json` in the state directory
//! (0600), next to the database and therefore not part of its backup. Links and tokens leave
//! this device only for the respective provider; the web UI never gets them back.

use std::collections::HashMap;
use std::io::ErrorKind;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use tokio::sync::Notify;

use super::microsoft::Microsoft;
use axum::http::StatusCode;

use crate::env_config::EnvConfig;
use crate::error::AppError;
use crate::files;

const MAX_ACCOUNTS: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    Google,
    Outlook,
    Apple,
    Other,
}

/// Deliberately without `Debug`: contains secrets.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Account {
    pub id: String,
    pub provider: Provider,
    /// Empty = unknown.
    #[serde(default)]
    pub name: String,
    #[serde(flatten)]
    pub access: Access,
}

#[cfg(test)]
impl Account {
    /// A link that is not stored anywhere.
    pub(super) fn link(id: &str) -> Self {
        Self {
            id: id.into(),
            provider: Provider::Other,
            name: String::new(),
            access: Access::Link {
                url: format!("https://h/{id}"),
            },
        }
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub(super) enum Access {
    Link { url: String },
    Microsoft(Grant),
    Google(Grant),
}

impl Access {
    pub(super) fn grant(&self) -> Option<&Grant> {
        match self {
            Self::Link { .. } => None,
            Self::Microsoft(g) | Self::Google(g) => Some(g),
        }
    }

    fn grant_mut(&mut self) -> Option<&mut Grant> {
        match self {
            Self::Link { .. } => None,
            Self::Microsoft(g) | Self::Google(g) => Some(g),
        }
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Grant {
    /// The provider's account id; empty = unknown.
    #[serde(default)]
    pub sub: String,
    /// The app the token was issued for; a different one may be configured later.
    pub client_id: String,
    /// Empty = the provider has ended the consent.
    pub refresh_token: String,
    /// When it was saved (epoch seconds).
    pub saved: i64,
    /// Calendars switched off. All others are shown, including new ones.
    #[serde(default)]
    pub off: Vec<String>,
}

#[derive(Default, Serialize, Deserialize)]
struct File {
    accounts: Vec<Account>,
}

/// Access tokens per connection, in memory only.
#[derive(Default)]
pub(super) struct Tokens(Mutex<HashMap<String, Token>>);

struct Token {
    /// The consent this token belongs to.
    refresh: String,
    access: String,
    until: Instant,
}

impl Tokens {
    pub(super) fn get(&self, id: &str, refresh: &str) -> Option<String> {
        let all = self.0.lock();
        let t = all.get(id)?;
        (t.refresh == refresh && Instant::now() < t.until).then(|| t.access.clone())
    }

    pub(super) fn keep(&self, id: &str, refresh: &str, access: &str, secs: u64) {
        let token = Token {
            refresh: refresh.into(),
            access: access.into(),
            until: Instant::now() + Duration::from_secs(secs.clamp(120, 86_400) - 60),
        };
        self.0.lock().insert(id.into(), token);
    }

    pub(super) fn forget(&self, id: &str) {
        self.0.lock().remove(id);
    }

    #[cfg(test)]
    pub(super) fn is_empty(&self) -> bool {
        self.0.lock().is_empty()
    }
}

pub struct Accounts {
    /// `None` = in memory only (tests).
    file: Option<PathBuf>,
    memory: Mutex<Vec<Account>>,
    pub(super) microsoft: Microsoft,
    pub(super) tokens: Tokens,
    /// Triggers a fetch after a change.
    pub(super) wake: Arc<Notify>,
}

impl Accounts {
    pub(crate) fn from_env() -> Self {
        let file = path(&crate::db::db_path());
        Self::new(&crate::env_config::global(), Some(file))
    }

    pub(crate) fn new(env: &EnvConfig, file: Option<PathBuf>) -> Self {
        Self {
            file,
            memory: Mutex::default(),
            microsoft: Microsoft::new(env.microsoft_client_id()),
            tokens: Tokens::default(),
            wake: Arc::default(),
        }
    }

    pub(super) fn all(&self) -> Result<Vec<Account>, AppError> {
        self.read(&self.memory.lock())
    }

    fn read(&self, memory: &[Account]) -> Result<Vec<Account>, AppError> {
        let Some(file) = &self.file else {
            return Ok(memory.to_vec());
        };
        match std::fs::read(file) {
            // Do not pass on the error text: it could quote a secret.
            Ok(b) => serde_json::from_slice::<File>(&b)
                .map(|f| f.accounts)
                .map_err(|_| AppError::Internal(format!("{}: unreadable", file.display()))),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(e.into()),
        }
    }

    /// Reads, changes and writes. On `Err` everything stays as it was; an unreadable file is
    /// never overwritten.
    pub(super) fn edit<T>(
        &self,
        f: impl FnOnce(&mut Vec<Account>) -> Result<T, AppError>,
    ) -> Result<T, AppError> {
        let mut memory = self.memory.lock();
        let mut accounts = self.read(&memory)?;
        let out = f(&mut accounts)?;
        let Some(file) = &self.file else {
            *memory = accounts;
            return Ok(out);
        };
        let json = serde_json::to_vec(&File { accounts })
            .map_err(|_| AppError::Internal("calendar connections: JSON".into()))?;
        files::write_atomic(file, &json, 0o600)?;
        // `write_atomic` keeps the permissions of an existing file.
        std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o600))?;
        Ok(out)
    }

    /// Forgets all connections, even if the file is unreadable.
    pub(super) fn clear(&self) -> std::io::Result<()> {
        let mut memory = self.memory.lock();
        memory.clear();
        self.tokens.0.lock().clear();
        match self.file.as_ref().map(std::fs::remove_file) {
            Some(Err(e)) if e.kind() != ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    /// Adds a connection and returns its id.
    pub(super) fn add(
        &self,
        provider: Provider,
        name: String,
        access: Access,
    ) -> Result<String, AppError> {
        let id = new_id()?;
        self.edit(|all| {
            if all.len() >= MAX_ACCOUNTS {
                return Err(AppError::Coded {
                    status: StatusCode::CONFLICT,
                    code: "calendar_limit",
                    values: serde_json::json!({ "max": MAX_ACCOUNTS }),
                    message: format!("You can connect at most {MAX_ACCOUNTS} calendars."),
                });
            }
            if all.iter().any(|a| a.access == access) {
                return Err(already());
            }
            all.push(Account {
                id: id.clone(),
                provider,
                name,
                access,
            });
            Ok(())
        })?;
        Ok(id)
    }

    /// Changes an account's consent.
    pub(super) fn edit_grant<T>(
        &self,
        id: &str,
        f: impl FnOnce(&mut Grant) -> T,
    ) -> Result<T, AppError> {
        self.edit(|all| {
            let account = all.iter_mut().find(|a| a.id == id);
            let grant = account.and_then(|a| a.access.grant_mut());
            grant.map(f).ok_or_else(unknown)
        })
    }

    pub(super) fn rename(&self, id: &str, name: &str) {
        let edited = self.edit(|all| {
            let account = all.iter_mut().find(|a| a.id == id);
            account.ok_or_else(unknown)?.name = name.into();
            Ok(())
        });
        if let Err(e) = edited {
            tracing::error!(error = %e, "could not save the calendar account name");
        }
    }

    /// New refresh token from the provider; empty = consent ended. If someone has reconnected
    /// in the meantime, their token wins.
    pub(super) fn renew(&self, id: &str, old: &str, new: &str) {
        let edited = self.edit_grant(id, |g| {
            if g.refresh_token == old {
                g.refresh_token = new.into();
                g.saved = crate::db::now();
            }
        });
        if let Err(e) = edited {
            tracing::error!(error = %e, "could not save the calendar consent");
        }
    }
}

/// For `pidash login-reset`: forgets the previous owner's links and accounts.
pub(crate) fn forget(db: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path(db)) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Next to the database `db`.
fn path(db: &Path) -> PathBuf {
    db.with_file_name("calendar-accounts.json")
}

pub(super) fn already() -> AppError {
    let text = "This calendar is already connected.";
    AppError::coded(StatusCode::CONFLICT, "calendar_known", text)
}

pub(super) fn unknown() -> AppError {
    let text = "This calendar is no longer connected.";
    AppError::coded(StatusCode::NOT_FOUND, "calendar_gone", text)
}

fn new_id() -> Result<String, AppError> {
    let mut b = [0u8; 8];
    SystemRandom::new()
        .fill(&mut b)
        .map_err(|_| AppError::Internal("no system randomness".into()))?;
    Ok(format!("{:016x}", u64::from_ne_bytes(b)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(url: &str) -> Access {
        Access::Link { url: url.into() }
    }

    #[test]
    fn file_is_private_and_never_overwritten_when_unreadable() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("calendar-accounts.json");
        let open = || Accounts::new(&EnvConfig::default(), Some(file.clone()));
        let a = open();
        assert!(a.all().unwrap().is_empty());
        std::fs::write(&file, r#"{"accounts":[]}"#).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        a.add(Provider::Apple, "Family".into(), link("https://h/secret"))
            .unwrap();
        let grant = Grant {
            sub: String::new(),
            client_id: "app".into(),
            refresh_token: "r".into(),
            saved: 1,
            off: vec!["x".into()],
        };
        a.add(Provider::Outlook, String::new(), Access::Microsoft(grant))
            .unwrap();
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        assert!(open().all().unwrap() == a.all().unwrap(), "after a restart");
        assert!(matches!(
            a.add(Provider::Other, String::new(), link("https://h/secret")),
            Err(AppError::Coded {
                code: "calendar_known",
                ..
            })
        ));

        std::fs::write(&file, "{broken secret").unwrap();
        let e = a.add(Provider::Other, String::new(), link("https://h/b"));
        assert!(!e.unwrap_err().to_string().contains("secret"));
        assert_eq!(std::fs::read(&file).unwrap(), b"{broken secret");
    }

    /// `pidash login-reset` runs in a separate process.
    #[test]
    fn login_reset_forgets_the_connections() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("broker.db");
        let a = Accounts::new(&EnvConfig::default(), Some(path(&db)));
        a.add(Provider::Other, String::new(), link("https://h/a"))
            .unwrap();
        forget(&db).unwrap();
        assert!(a.all().unwrap().is_empty());
    }

    #[test]
    fn at_most_twenty() {
        let a = Accounts::new(&EnvConfig::default(), None);
        for i in 0..MAX_ACCOUNTS {
            a.add(
                Provider::Other,
                String::new(),
                link(&format!("https://h/{i}")),
            )
            .unwrap();
        }
        assert!(a
            .add(Provider::Other, String::new(), link("https://h/x"))
            .is_err());
        assert_eq!(a.all().unwrap().len(), MAX_ACCOUNTS);
    }
}
