//! Connection to the lamp service.
//!
//! The service (`packaging/libexec/dirigera-daemon.py`, a user unit) handles the communication
//! with the hubs, holds their keys and listens on a Unix socket. PiDash sends one command per
//! line and reads one reply line. This keeps the controls in the versioned `/api/v1`, and the
//! Stream Deck does not need to know the devices.
//!
//! Which hubs exist here is up to the plugins ([`Hub`]). Every command names them, so the service
//! talks to no other hub, no matter which of the two programs was restarted last. Without a hub
//! nothing connects to the service.
//!
//! The public interface is **typed** ([`LightAction`] / [`LightError`]), so callers do not have
//! to match `"ERR"` strings.

pub(crate) mod blinking;
pub(crate) mod hub;

use std::net::Ipv4Addr;
use std::path::Path;
use std::time::Duration;

use tokio::net::UnixStream;

use crate::error::AppError;
use crate::tools::Tools;
use crate::AppState;

/// Where the package `pidash-lights` puts the service, and what runs it.
const SERVICE: &str = "/usr/libexec/pidash/dirigera-daemon.py";
const PYTHON: &str = "python3";

/// Is the service not installed on this device? Then no hub can be paired or reached. Looks,
/// starts nothing.
pub(crate) fn service_missing(tools: &Tools) -> bool {
    // The tests run on machines without the package and still have every plugin on.
    !cfg!(test) && missing_at(Path::new(SERVICE), Path::new(PYTHON), tools)
}

fn missing_at(script: &Path, python: &Path, tools: &Tools) -> bool {
    !script.is_file() || !tools.has(python)
}

/// Limit for connecting to the daemon's local socket. 1 s is very generous for a Unix socket on
/// the same host. [`crate::linesock::exchange`] limits the write and read that follow.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(1);

/// A kind of hub that a plugin brings along.
#[derive(Clone, Copy)]
pub(crate) struct Hub {
    /// Its name for the service. The devices of a hub name it as their `source` and at the start
    /// of their id (`<id>_…`).
    pub id: &'static str,
    /// The exception: its devices have no `source`, and the groups of the service consist of them.
    pub groups: bool,
}

/// What a group of lights or outlets should do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LightAction {
    On,
    Off,
    Toggle,
    /// Brighter or dimmer by this many percentage points (may be negative).
    DimBy(i32),
}

impl LightAction {
    /// Command for the daemon, e.g. `on` or `dim-by 10`.
    fn cmd(self) -> String {
        match self {
            LightAction::On => "on".into(),
            LightAction::Off => "off".into(),
            LightAction::Toggle => "toggle".into(),
            LightAction::DimBy(d) => format!("dim-by {d}"),
        }
    }
}

/// Error of the lights control; separates transport errors from daemon errors.
#[derive(Clone, Debug)]
pub enum LightError {
    /// The plugin of the hub is off; the service was not asked.
    Off,
    /// Daemon or socket unreachable.
    Unreachable,
    /// The daemon reports an error (e.g. unknown group).
    Daemon(String),
}

/// Sends one line and returns the (trimmed) reply line.
async fn exchange(state: &AppState, line: String) -> Result<String, LightError> {
    let connect = UnixStream::connect(&state.infra.lamp_socket);
    let reply = match tokio::time::timeout(CONNECT_TIMEOUT, connect).await {
        Ok(Ok(stream)) => crate::linesock::exchange(stream, format!("{line}\n").as_bytes())
            .await
            .ok(),
        _ => None,
    };
    parse_resp(reply)
}

/// Sends a command together with the hubs that are on: `hubs a,b <command>`.
async fn send(state: &AppState, cmd: &str) -> Result<String, LightError> {
    let hubs: Vec<_> = state.plugins.lamp_hubs().map(|h| h.id).collect();
    if hubs.is_empty() {
        return Err(LightError::Off);
    }
    match exchange(state, format!("hubs {} {cmd}", hubs.join(","))).await {
        // A service from before the update only knows the bare command and always uses every hub.
        // Not remembered: a newer one takes a bare command as a request for every hub.
        Err(LightError::Daemon(m)) if m == "ERR: unknown cmd hubs" => {
            exchange(state, cmd.into()).await
        }
        reply => reply,
    }
}

/// For commands that only concern the groups of the service and their hub.
async fn send_to_groups(state: &AppState, cmd: &str) -> Result<String, LightError> {
    match state.plugins.lamp_hubs().any(|h| h.groups) {
        true => send(state, cmd).await,
        false => Err(LightError::Off),
    }
}

/// Is the hub of this device on? A service from before the update would also switch the others.
fn is_on(state: &AppState, device: &str) -> bool {
    let of = |hub: &str| device.strip_prefix(hub).is_some_and(|r| r.starts_with('_'));
    let hidden = state
        .plugins
        .off()
        .split(' ')
        .any(|id| !id.is_empty() && of(id));
    !hidden && state.plugins.lamp_hubs().any(|h| h.groups || of(h.id))
}

/// The device list without the devices of other hubs, otherwise unchanged. A service from before
/// the update reports them all.
fn only(hubs: &[Hub], list: String) -> String {
    use serde_json::Value;
    let Ok(all) = serde_json::from_str::<Vec<Value>>(&list) else {
        return list;
    };
    let ours = |d: &Value| match d["source"].as_str() {
        Some(source) => hubs.iter().any(|h| h.id == source),
        None => hubs.iter().any(|h| h.groups),
    };
    match all.iter().all(ours) {
        true => list,
        false => Value::from_iter(all.into_iter().filter(ours)).to_string(),
    }
}

/// Turns the daemon's reply (or the lack of one) into a typed result.
fn parse_resp(r: Option<String>) -> Result<String, LightError> {
    match r {
        None => Err(LightError::Unreachable),
        Some(s) if s.starts_with("ERR") => Err(LightError::Daemon(s)),
        Some(s) => Ok(s),
    }
}

/// Current on/off state of all groups as a JSON string (`{"ceiling":"ON",…}`).
pub async fn status(state: &AppState) -> Result<String, LightError> {
    send_to_groups(state, "status").await
}

/// Which hubs are paired, `{"<hub>":bool,…}`, whether they are on or not.
pub async fn setup(state: &AppState) -> Result<String, LightError> {
    send(state, "setup").await
}

/// Starts pairing in the background of the daemon.
pub async fn pair(
    state: &AppState,
    hub: &str,
    address: Option<Ipv4Addr>,
) -> Result<String, LightError> {
    let address = address.map(|a| format!(" {a}")).unwrap_or_default();
    send(state, &format!("pair {hub}{address}")).await
}

pub async fn pair_status(state: &AppState) -> Result<String, LightError> {
    send(state, "pair-status").await
}

pub async fn pair_cancel(state: &AppState) -> Result<String, LightError> {
    send(state, "pair-cancel").await
}

/// Deletes the hub's key and address in the daemon.
pub async fn forget(state: &AppState, hub: &str) -> Result<String, LightError> {
    send(state, &format!("forget {hub}")).await
}

/// Raw JSON of the motion sensors from the daemon (`motion` command): `{"sensors":{…},
/// "last_motion":…}`. The daemon records the time of the last detection.
pub async fn motion(state: &AppState) -> Result<String, LightError> {
    send(state, "motion").await
}

/// All devices (lights, outlets, sensors, switches) as a JSON array from the daemon
/// (`devices`): room, capabilities, state.
pub async fn devices(state: &AppState) -> Result<String, LightError> {
    let list = send(state, "devices").await?;
    Ok(only(&state.plugins.lamp_hubs().collect::<Vec<_>>(), list))
}

/// Command for a single device (hub ID), e.g. `on`, `level 40`, `temp 2700`, `color 120 1`.
/// Callers must validate the ID and values first (line protocol).
pub async fn device(state: &AppState, id: &str, cmd: &str) -> Result<String, LightError> {
    match is_on(state, id) {
        true => send(state, &format!("device {id} {cmd}")).await,
        false => Err(LightError::Off),
    }
}

/// Runs a [`LightAction`] on a group.
pub async fn group(state: &AppState, id: &str, action: LightAction) -> Result<String, LightError> {
    send_to_groups(state, &format!("group {id} {}", action.cmd())).await
}

/// The hub of a lamp, or the lamp itself, did not react: the request was fine. The daemon reports
/// `ERR: hub: …` (IKEA), `ERR: hue: …` or, for a group, `ERR: … did not switch`.
fn no_reaction(error: &str) -> bool {
    error.starts_with("ERR: hub:")
        || error.starts_with("ERR: hue:")
        || error.ends_with(" did not switch")
}

/// The hub answered, but does not take this value.
fn refused(error: &str) -> bool {
    error.starts_with("ERR: refused:")
}

/// The daemon's text for people.
fn without_mark(error: &str) -> &str {
    error.strip_prefix("ERR: ").unwrap_or(error)
}

/// If the daemon itself reports `ERR`, the request was wrong (400 with the daemon's text), unless
/// the lamps do not react or their hub refuses the setting; if it is unreachable, a service is down (both 503).
impl From<LightError> for AppError {
    fn from(e: LightError) -> Self {
        match e {
            LightError::Off => AppError::NotFound("unknown device".into()),
            LightError::Daemon(m) if no_reaction(&m) => daemon_unreachable(),
            LightError::Daemon(m) if refused(&m) => {
                AppError::Unavailable("The lamp hub did not accept this setting.".into())
            }
            LightError::Daemon(m) => AppError::BadRequest(without_mark(&m).into()),
            LightError::Unreachable => daemon_unreachable(),
        }
    }
}

/// 503 "Lights are offline" (the single source of this text).
pub(crate) fn daemon_unreachable() -> AppError {
    AppError::Unavailable("Lights are offline".into())
}

/// For a list or state: any error (including an `ERR` from the daemon) is a 503, but only if a hub
/// that is on was ever paired here; otherwise nothing is missing.
pub(crate) fn or_empty(
    state: &AppState,
    reply: Result<String, LightError>,
    empty: &str,
) -> Result<String, AppError> {
    reply.or_else(|e| {
        if matches!(e, LightError::Off) {
            return Ok(empty.into());
        }
        let setup = crate::setup::get(&state.db).without(state.plugins.off());
        match setup.lights() {
            true => Err(daemon_unreachable()),
            false => Ok(empty.into()),
        }
    })
}

#[cfg(test)]
mod service_tests;

#[cfg(test)]
mod tests {
    use super::{missing_at, service_missing, LightAction, LightError, Tools};

    /// The script of the package and python3, which the package requires: both or no lamps.
    #[test]
    fn the_service_needs_its_script_and_python() {
        let dir = tempfile::tempdir().unwrap();
        let (script, python) = (dir.path().join("daemon.py"), dir.path().join("python3"));
        let tools = Tools::default();
        assert!(missing_at(&script, &python, &tools));
        std::fs::write(&script, "").unwrap();
        assert!(missing_at(&script, &python, &tools), "the script alone");
        crate::test_support::write_script(&python, "#!/bin/sh\n");
        assert!(!missing_at(&script, &python, &tools));
        std::fs::remove_file(&script).unwrap();
        assert!(missing_at(&script, &python, &tools), "python alone");
        // Not looked for in tests: they have every plugin on.
        assert!(!service_missing(&tools));
    }

    #[test]
    fn action_cmd_strings() {
        assert_eq!(LightAction::On.cmd(), "on");
        assert_eq!(LightAction::Off.cmd(), "off");
        assert_eq!(LightAction::Toggle.cmd(), "toggle");
        assert_eq!(LightAction::DimBy(10).cmd(), "dim-by 10");
        assert_eq!(LightAction::DimBy(-10).cmd(), "dim-by -10");
    }

    #[test]
    fn parse_resp_maps_replies() {
        assert!(matches!(
            super::parse_resp(None),
            Err(LightError::Unreachable)
        ));
        assert!(matches!(
            super::parse_resp(Some("ERR: unknown group".into())),
            Err(LightError::Daemon(_))
        ));
        assert_eq!(super::parse_resp(Some("ON".into())).unwrap(), "ON");
    }
}
