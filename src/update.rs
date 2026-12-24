//! Updates from the web app: the unprivileged side.
//!
//! The service cannot and must not install packages. It only puts an empty request file into
//! its RuntimeDirectory ([`Request`]), on which the root unit `pidash-update.path` starts
//! `pidash-update.sh`. Nothing but "check", "install", "update the system" and "install the
//! security updates of the system" can be expressed this way; package names, sources and versions are up to the script alone. Its result is in JSON files owned
//! by root that are only read here.

use std::path::PathBuf;
use std::time::Duration;

use serde::Serialize;
use serde_json::Value;

/// Distance of an update to whatever plugins announce, before and after (the script also asks again via
/// `GET /api/v1/update` right before installing).
pub const INSTALL_MARGIN: i64 = 20 * 60;
/// Distance for a mere restart of the service (a few seconds).
pub const RESTART_MARGIN: i64 = 2 * 60;

/// No running update can be older than this (time limits in the script).
const RUN_MAX_SECS: i64 = 60 * 60;
/// How long a request may lie unnoticed before it no longer counts as queued.
const REQUEST_MAX: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request {
    Check,
    Install,
    /// All packages except PiDash. There is no way back.
    System,
    /// Those system packages that close security holes, without anybody asking. The root side
    /// does nothing unless the owner left `pidash-update-auto.timer` enabled.
    Auto,
}

const REQUESTS: [Request; 4] = [
    Request::Install,
    Request::System,
    Request::Auto,
    Request::Check,
];

impl Request {
    /// File name that `pidash-update.path` waits for.
    fn file(self) -> &'static str {
        match self {
            Request::Check => "update-check",
            Request::Install => "update-install",
            Request::System => "update-system",
            Request::Auto => "update-auto",
        }
    }
}

/// The directories involved (temporary in tests).
pub struct Paths {
    /// `/run/pidash`; `None` = not under systemd.
    requests: Option<PathBuf>,
    /// `/var/lib/pidash-update`.
    status: PathBuf,
}

/// Response of `GET /api/v1/update`.
#[derive(Debug, Serialize)]
pub struct Status {
    /// Is the root part installed?
    pub supported: bool,
    /// Installed version (from the last check, otherwise that of the program).
    pub installed: String,
    /// What is running: `queued`, `checking`, `downloading`, `installing`, `verifying`,
    /// `rolling_back`, `system_installing`, `system_before`, `system_waiting` (for the end of a prayer),
    /// `restarting`; otherwise `null`.
    pub running: Option<String>,
    /// Last check `{at, result, installed, available, message}`.
    pub check: Option<Value>,
    /// Last installation `{at, result, from, to, message}`.
    pub last: Option<Value>,
    /// Last check of the other packages `{at, result, count, restart, message}`.
    pub system_check: Option<Value>,
    /// Last update of the other packages `{at, result, message}`.
    pub system_last: Option<Value>,
    /// Why nothing may be installed right now, otherwise `null`.
    pub blocked: Option<String>,
}

impl Paths {
    pub fn from_env() -> Self {
        let env = crate::env_config::global();
        Self {
            requests: env.runtime_dir(),
            status: env.update_dir(),
        }
    }

    fn supported(&self) -> bool {
        self.requests.is_some() && self.status.is_dir()
    }

    fn read(&self, name: &str) -> Option<Value> {
        let text = std::fs::read_to_string(self.status.join(name)).ok()?;
        serde_json::from_str(&text).ok()
    }

    pub fn status(&self, now: i64, blocked: Option<String>) -> Status {
        // After a manual update the last check no longer applies.
        let check = self.read("check.json").filter(|c| {
            c["installed"]
                .as_str()
                .is_none_or(|v| v.is_empty() || is_own_version(v))
        });
        let installed = check
            .as_ref()
            .and_then(|c| c["installed"].as_str())
            .filter(|v| !v.is_empty())
            .unwrap_or(env!("CARGO_PKG_VERSION"))
            .to_string();
        Status {
            supported: self.supported(),
            installed,
            running: self.running(now),
            check,
            last: self.read("last.json"),
            system_check: self.read("system-check.json"),
            system_last: self.read("system-last.json"),
            blocked,
        }
    }

    fn running(&self, now: i64) -> Option<String> {
        let queued = REQUESTS.iter().any(|r| {
            self.requests
                .as_deref()
                .and_then(|d| std::fs::metadata(d.join(r.file())).ok())
                .and_then(|m| m.modified().ok()?.elapsed().ok())
                .is_some_and(|age| age < REQUEST_MAX)
        });
        let state = self.read("state.json").filter(|s| {
            // From before the boot = aborted (power loss).
            s["at"].as_i64().is_some_and(|at| {
                (0..RUN_MAX_SECS).contains(&(now - at)) && uptime().is_none_or(|up| now - at <= up)
            })
        });
        state
            .and_then(|s| s["state"].as_str().map(str::to_string))
            .filter(|s| s != "idle")
            .or_else(|| queued.then(|| "queued".to_string()))
    }

    /// Places the request. `false` = the root part is missing.
    pub fn request(&self, r: Request) -> std::io::Result<bool> {
        let Some(dir) = self.requests.as_deref().filter(|_| self.supported()) else {
            return Ok(false);
        };
        std::fs::write(dir.join(r.file()), "")?;
        Ok(true)
    }
}

fn is_own_version(rpm: &str) -> bool {
    rpm.split('-').next() == Some(env!("CARGO_PKG_VERSION"))
}

fn uptime() -> Option<i64> {
    let text = std::fs::read_to_string("/proc/uptime").ok()?;
    text.split('.').next()?.parse().ok()
}

/// Delay of the first check after the start (keeps load off the boot).
const FIRST_CHECK: Duration = Duration::from_secs(10 * 60);
const CHECK_EVERY: Duration = Duration::from_secs(24 * 60 * 60);

/// Endless task: has the system look for an update once a day.
pub async fn run() {
    tokio::time::sleep(FIRST_CHECK).await;
    let mut tick = tokio::time::interval(CHECK_EVERY);
    loop {
        tick.tick().await;
        if let Err(e) = Paths::from_env().request(Request::Check) {
            tracing::warn!(error = %e, "update check not requested");
        }
    }
}

/// The hours of the night, in the time zone of PiDash's settings (the system clock of the image
/// is in UTC), in which the security updates of the system may install and restart the device.
const NIGHT: std::ops::Range<u32> = 2..5;
/// One request per night.
const NIGHT_EVERY: Duration = Duration::from_secs(20 * 60 * 60);

/// Is now the moment to ask for the security updates? At night, nothing audible, no plugin in
/// the middle of something or about to be, and not asked this night yet.
fn night_is_free(hour: u32, playing: bool, busy: bool, last: Option<Duration>) -> bool {
    NIGHT.contains(&hour) && !playing && !busy && last.is_none_or(|ago| ago >= NIGHT_EVERY)
}

fn playing(state: &crate::AppState) -> bool {
    let np = state.now_playing.read();
    np.event.is_some() || (!np.source.is_empty() && !np.paused)
}

/// Endless task: asks once a night for the security updates of the system.
pub async fn run_night(state: std::sync::Arc<crate::AppState>) {
    run_night_with(state, Paths::from_env).await;
}

/// Not at once after a start: `last` does not survive one, so every start in the night would ask
/// again, and before the engine has said what plays.
async fn run_night_with(state: std::sync::Arc<crate::AppState>, paths: impl Fn() -> Paths) {
    use chrono::Timelike;
    let mut last: Option<std::time::Instant> = None;
    tokio::time::sleep(FIRST_CHECK).await;
    let mut tick = tokio::time::interval(Duration::from_secs(10 * 60));
    loop {
        tick.tick().await;
        let hour = chrono::Utc::now()
            .with_timezone(&state.settings.read().tz())
            .hour();
        let busy = state.plugins.busy_until(&state, INSTALL_MARGIN).is_some();
        if !night_is_free(hour, playing(&state), busy, last.map(|t| t.elapsed())) {
            continue;
        }
        match paths().request(Request::Auto) {
            Ok(true) => last = Some(std::time::Instant::now()),
            Ok(false) => {}
            Err(e) => tracing::warn!(error = %e, "security updates not requested"),
        }
    }
}

#[cfg(test)]
pub(crate) fn test_paths(dir: &std::path::Path) -> Paths {
    let (requests, status) = (dir.join("run"), dir.join("status"));
    std::fs::create_dir_all(&requests).unwrap();
    std::fs::create_dir_all(&status).unwrap();
    Paths {
        requests: Some(requests),
        status,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn request_is_just_an_empty_file_and_counts_as_queued() {
        let dir = tempfile::tempdir().unwrap();
        let p = test_paths(dir.path());
        assert_eq!(p.status(0, None).running, None);
        assert!(p.request(Request::Install).unwrap());
        assert_eq!(
            std::fs::read(dir.path().join("run/update-install")).unwrap(),
            b""
        );
        assert_eq!(p.status(0, None).running.as_deref(), Some("queued"));
    }

    /// What the service can ask for, the root unit must wait for and the script must know.
    #[test]
    fn root_part_knows_every_request() {
        let unit = include_str!("../packaging/systemd/system/pidash-update.path");
        let script = include_str!("../packaging/libexec/pidash-update.sh");
        for r in REQUESTS {
            let f = r.file();
            assert!(
                unit.contains(&format!("\nPathExists=/run/pidash/{f}\n")),
                "{f}"
            );
            assert!(script.contains(&format!("[ -e \"$REQ/{f}\" ]")), "{f}");
            assert!(
                script.contains(&format!("\"${{REQ:?}}/{f}\"")),
                "{f} is not deleted"
            );
        }
    }

    #[test]
    fn security_updates_are_asked_for_once_in_a_free_night() {
        let h = |n: u64| Some(Duration::from_secs(n * 3600));
        assert!(night_is_free(2, false, false, None));
        assert!(night_is_free(4, false, false, h(20)));
        for day in [0, 1, 5, 12, 23] {
            assert!(!night_is_free(day, false, false, None), "{day} h");
        }
        assert!(!night_is_free(3, true, false, None), "something plays");
        assert!(!night_is_free(3, false, true, None), "a plugin is busy");
        assert!(!night_is_free(4, false, false, h(2)), "asked this night");

        let (state, _rx) = crate::test_support::test_state();
        assert!(!playing(&state));
        state.now_playing.write().source = "radio:x".into();
        assert!(playing(&state));
        state.now_playing.write().paused = true;
        assert!(!playing(&state));
        state.now_playing.write().event = Some("Fajr".into());
        assert!(
            playing(&state),
            "a call to prayer sounds while the music is paused"
        );
    }

    /// A start in the middle of a free night: the request waits like the first check, and then
    /// comes once.
    #[tokio::test(start_paused = true)]
    async fn a_start_in_the_night_does_not_ask_for_security_updates_at_once() {
        use chrono::Timelike;
        let (state, _rx) = crate::test_support::test_state();
        // A zone in which it is three o'clock at night now.
        let east = (27 - i64::from(chrono::Utc::now().hour())) % 24;
        let zone = match east {
            0..=12 => format!("Etc/GMT-{east}"),
            _ => format!("Etc/GMT+{}", 24 - east),
        };
        state.settings.write().timezone = zone;
        crate::test_support::far_from_busy(&state);
        let dir = tempfile::tempdir().unwrap();
        let (at, asked) = (dir.path().to_owned(), dir.path().join("run/update-auto"));
        let task = tokio::spawn(run_night_with(state, move || test_paths(&at)));
        tokio::time::sleep(FIRST_CHECK - Duration::from_secs(1)).await;
        assert!(!asked.exists(), "at once");
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert!(asked.exists());
        std::fs::remove_file(&asked).unwrap();
        tokio::time::sleep(Duration::from_secs(3 * 60 * 60)).await;
        assert!(!asked.exists(), "twice in one night");
        task.abort();
    }

    #[test]
    fn nothing_is_created_without_the_root_part() {
        let dir = tempfile::tempdir().unwrap();
        let p = test_paths(dir.path());
        std::fs::remove_dir(dir.path().join("status")).unwrap();
        assert!(!p.request(Request::Install).unwrap());
        assert!(!p.status(0, None).supported);
        assert_eq!(
            std::fs::read_dir(dir.path().join("run")).unwrap().count(),
            0
        );
    }

    #[test]
    fn status_reads_the_files_of_the_script() {
        let dir = tempfile::tempdir().unwrap();
        let p = test_paths(dir.path());
        let put = |n: &str, v: Value| {
            std::fs::write(dir.path().join("status").join(n), v.to_string()).unwrap()
        };
        assert_eq!(p.status(0, None).installed, env!("CARGO_PKG_VERSION"));
        let own = concat!(env!("CARGO_PKG_VERSION"), "-1.el10");
        put("check.json", json!({"at": 5, "installed": own}));
        put("last.json", json!({"result": "ok"}));
        put(
            "system-check.json",
            json!({"result": "available", "count": "7"}),
        );
        put("system-last.json", json!({"result": "interrupted"}));
        put("state.json", json!({"at": 1000, "state": "installing"}));
        let s = p.status(1010, None);
        assert_eq!(s.installed, own);
        assert_eq!(s.running.as_deref(), Some("installing"));
        assert_eq!(s.last.unwrap()["result"], "ok");
        assert_eq!(s.system_check.unwrap()["count"], "7");
        assert_eq!(s.system_last.unwrap()["result"], "interrupted");
        // After a power failure the state stands still: it does not count as running forever.
        assert_eq!(p.status(1000 + RUN_MAX_SECS, None).running, None);
        put("state.json", json!({"at": 1000, "state": "idle"}));
        assert_eq!(p.status(1010, None).running, None);
        // Updated by hand since: the old check no longer means anything.
        put(
            "check.json",
            json!({"installed": "0.0.1-1.el10", "result": "available"}),
        );
        let s = p.status(1010, None);
        assert_eq!(s.installed, env!("CARGO_PKG_VERSION"));
        assert!(s.check.is_none());
        // Broken file: no crash.
        std::fs::write(dir.path().join("status/check.json"), "{").unwrap();
        assert!(p.status(1010, None).check.is_none());
    }
}
