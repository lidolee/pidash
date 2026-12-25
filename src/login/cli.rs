//! `pidash setup-code`, `login-reset` and `key …`: management on the device. Whoever may write the
//! database is authorized. The running service picks up changes by itself
//! ([`super::Gate::refresh`]).

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use chrono::DateTime;
use parking_lot::Mutex;
use rusqlite::{Connection, OpenFlags};

use super::clients::{clean_name, Client, Kind};
use super::rules::SETUP_CODE;
use super::run_as;
use super::secret::{hash, random_hex};
use super::stored::{parse, to_json, State, Stored, KV_KEY};
use crate::db::{self, Db};
use crate::env_config::DEFAULT_PORT;
use crate::error::AppError;

const HELP: &str = "Usage: pidash [command]

Without a command, PiDash runs as a server (normally started by the system).

  setup-code        show the code for creating the account
  login-reset       remove the account and sign everybody out
  key add <name>    create an API key
  key list          list the API keys
  key remove <id>   remove an API key
  --version         show the version";

const USAGE: &str = "Usage: pidash key add <name> | pidash key list | pidash key remove <id>";

/// Runs a management command and returns the exit code; `None`: no command, so run the server.
pub(crate) fn run(args: &[String]) -> Option<i32> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    if let Some(answer) = only_told(&args) {
        return Some(show(answer));
    }
    let command: fn(&Path, &[&str]) -> Result<String, String> = match args.first() {
        Some(&"setup-code") => return Some(show(setup_code())),
        Some(&"login-reset") => |db, _| reset(db),
        Some(&"key") => |db, args| key(db, args),
        Some(&"help") => return Some(show(Ok(HELP.into()))),
        Some(&("--version" | "-V")) => return Some(show(Ok(env!("CARGO_PKG_VERSION").into()))),
        // Otherwise a typo would start a second server with an empty database.
        Some(other) => return Some(show(Err(format!("Unknown command: {other}\n\n{HELP}")))),
        None => return None,
    };
    let mut path = db::db_path();
    if crate::env_config::global().db_override().is_none() && !path.exists() {
        path = "/var/lib/pidash/broker.db".into();
    }
    let done = run_as::owner_of_data(&path, &args).and_then(|()| command(&path, &args[1..]));
    Some(show(done))
}

/// Arguments that run no command: a question about one, or more than it takes. Whoever asks what
/// `login-reset` does must not lose the account.
pub(super) fn only_told(args: &[&str]) -> Option<Result<String, String>> {
    if args.iter().any(|a| ["--help", "-h"].contains(a)) {
        return Some(Ok(HELP.into()));
    }
    match args {
        [command @ ("setup-code" | "login-reset"), other, ..] => {
            Some(Err(format!("{command} takes no {other}\n\n{HELP}")))
        }
        _ => None,
    }
}

fn show(result: Result<String, String>) -> i32 {
    match result {
        Ok(text) => {
            println!("{text}");
            0
        }
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

/// Defines `pidash_port`, which prints the port of the installed service.
const PORT_SCRIPT: &str = "/usr/libexec/pidash/pidash-port.sh";

/// The port the unit of the service sets; the usual one where there is no package.
pub(super) fn service_port(script: &Path) -> u16 {
    let mut sh = std::process::Command::new("sh");
    sh.args(["-c", ". \"$1\" && pidash_port", "sh"]).arg(script);
    let said = sh.output().map(|out| out.stdout).unwrap_or_default();
    let port = String::from_utf8_lossy(&said).trim().parse();
    port.unwrap_or(DEFAULT_PORT)
}

/// The code exists only in the memory of the running service, which shows it to the device itself.
fn setup_code() -> Result<String, String> {
    // `sudo` does not pass on the environment of the service.
    let port = crate::env_config::global().port_set();
    let port = port.unwrap_or_else(|| service_port(Path::new(PORT_SCRIPT)));
    let url = format!("http://127.0.0.1:{port}{SETUP_CODE}");
    let mut curl = std::process::Command::new("curl");
    curl.args(["-q", "-s", "--noproxy", "*", "--max-time", "10", &url]);
    let out = curl.output().map_err(|e| format!("curl: {e}"))?;
    code_text(&out.stdout)
}

/// `sudo` prints this in a terminal of root, but the service that says it runs without rights: a
/// control character could draw a false prompt.
fn printable(text: &str) -> String {
    let shown = text.chars().filter(|c| !c.is_control());
    shown.take(500).collect()
}

pub(super) fn code_text(answer: &[u8]) -> Result<String, String> {
    let v: serde_json::Value = serde_json::from_slice(answer).unwrap_or_default();
    let is_code = |c: &&str| c.len() <= 20 && c.chars().all(|c| c.is_ascii_alphanumeric());
    if let Some(code) = v["code"].as_str().filter(is_code) {
        let half = code.len() / 2;
        let url = v["url"].as_str().unwrap_or_default();
        let scan = match crate::qr::terminal(url).filter(|_| !url.is_empty()) {
            Some(qr) => format!("{qr}\nScan this with your phone, or open PiDash in a browser"),
            None => "Open PiDash in a browser".into(),
        };
        return Ok(format!(
            "Setup code: {} {}\n{scan} and create your account. The code is valid for 10 minutes.",
            &code[..half],
            &code[half..]
        ));
    }
    let why = v["error"]["message"].as_str();
    Err(printable(
        why.unwrap_or("PiDash does not answer. Is it running?"),
    ))
}

/// Changes the stored state; an unreadable one is an error unless `f` replaces it.
fn edit<T>(
    path: &Path,
    f: impl FnOnce(Result<Stored, AppError>) -> Result<(Stored, T), AppError>,
) -> Result<T, String> {
    let fail = |e: rusqlite::Error| {
        use rusqlite::ErrorCode::{CannotOpen, PermissionDenied, ReadOnly};
        let closed = e.sqlite_error_code();
        let closed = closed.is_some_and(|c| [CannotOpen, PermissionDenied, ReadOnly].contains(&c));
        let hint = if closed { "\nIs `sudo` missing?" } else { "" };
        format!("{}: {e}{hint}", path.display())
    };
    // Without CREATE: a wrong path is an error, not a new empty database.
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE);
    let conn = conn.map_err(fail)?;
    conn.busy_timeout(Duration::from_secs(5)).map_err(fail)?;
    let db: Db = Arc::new(Mutex::new(conn));
    let mut out = None;
    let written = db::try_kv_update(&db, KV_KEY, |old| {
        let result = f(parse(old)).and_then(|(s, value)| Ok((to_json(&s)?, value)));
        let (json, value) = match result {
            Ok((json, value)) => (Some(json), Ok(value)),
            Err(e) => (None, Err(e.to_string())),
        };
        out = Some(value);
        json.map(|j| (KV_KEY.to_string(), j)).into_iter().collect()
    });
    written.map_err(fail)?;
    out.unwrap_or_else(|| Err("not saved".into()))
}

pub(super) fn reset(path: &Path) -> Result<String, String> {
    let (had, n, keys) = edit(path, |s| {
        // Unreadable: there may have been an account.
        let mut s = s.unwrap_or_else(|_| Stored::locked());
        let had = !matches!(s.state(), State::Setup { .. });
        let before = s.all().count();
        s.sign_out_all();
        let (gone, keys) = (before - s.all().count(), s.clients.len());
        if had {
            // What the account protected must not open up without it, not even for display, and its
            // keys are not valid for the next one. Without an account, the keys wait for the first
            // one.
            s.closed = true;
            s.clients.clear();
        }
        (s.owner, s.account, s.enabled) = (None, None, false);
        Ok((s, (had, gone, keys)))
    })?;
    crate::plugins::forget_owner_offline(path).map_err(|e| format!("Signed out, but {e}"))?;
    let done = match had {
        true => format!(
            "The account was removed: {n} browser(s) and screen(s) signed out, calendars \
             disconnected.\n\
             {keys} API key(s) removed. After creating the new account, make new ones with \
             `sudo pidash key add <name>`."
        ),
        false => "There was no account. API keys were kept; once there is one, PiDash asks \
                  which of them may stay."
            .into(),
    };
    Ok(format!(
        "{done}\n\
         To create a new account, open PiDash in a browser. The code for it: \
         sudo pidash setup-code"
    ))
}

pub(super) fn key(path: &Path, args: &[&str]) -> Result<String, String> {
    match args {
        ["add", name] => edit(path, |s| {
            let (mut s, secret) = (s?, random_hex()?);
            let id = s.add(Kind::Key, &clean_name(name), hash(&secret), None)?;
            let wait = match s.state() {
                State::Account => "",
                _ => " (create your account, then choose Keep in PiDash)",
            };
            let text = format!("Key {id}, shown only this once{wait}:\n{secret}");
            Ok((s, text))
        }),
        ["list"] => edit(path, |s| {
            let s = s?;
            let keys = s.clients.iter().filter(|c| c.kind == Kind::Key);
            let account = s.state() == State::Account;
            let lines = keys.map(|c| {
                let day = DateTime::from_timestamp(c.last_used, 0).unwrap_or_default();
                let wait = match (account, c.undecided) {
                    (false, _) => "\tnot active: create your account, then choose Keep in PiDash",
                    (true, true) => "\tnot active: choose Keep in PiDash (Settings, Account)",
                    (true, false) => "",
                };
                format!(
                    "{}\t{}\tlast used {}{wait}",
                    c.id,
                    c.name,
                    day.format("%Y-%m-%d")
                )
            });
            let text = lines.collect::<Vec<_>>().join("\n");
            let text = if text.is_empty() {
                "No keys.".into()
            } else {
                text
            };
            Ok((s, text))
        }),
        ["remove", id] => edit(path, |s| {
            let mut s = s?;
            let known = |c: &&Client| c.kind == Kind::Key && c.id.to_string() == *id;
            let found = s.clients.iter().find(known).map(|c| c.id);
            let found =
                found.ok_or_else(|| AppError::NotFound(format!("There is no key {id}.")))?;
            s.take(found);
            Ok((s, format!("Key {id} removed.")))
        }),
        _ => Err(USAGE.into()),
    }
}
