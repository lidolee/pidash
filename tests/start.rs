//! Starts the built program on an empty device: the startup sequence (`main.rs`) and all
//! background tasks run as shipped. No network: every outgoing request ends at a proxy that
//! does not exist.

use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// The test's API token; it only works once an account exists ([`Device::with_account`]).
const TOKEN: &str = "test-token-only-for-this-directory";

/// The running service; ends with the test, even if the test fails.
struct Device {
    child: Child,
    base: String,
    log: std::path::PathBuf,
}

impl Drop for Device {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Device {
    /// All paths are in `dir`; `path` is the search path for tools.
    fn start(dir: &Path, path: &str) -> Self {
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .and_then(|l| l.local_addr())
            .expect("free port")
            .port();
        let mut device = Self::spawn(dir, path, port);
        let end = Instant::now() + Duration::from_secs(30);
        while device.get("/healthz").0 != 200 {
            let exit = device.child.try_wait().expect("process state");
            assert!(exit.is_none(), "exited: {exit:?}\n{}", device.log());
            assert!(Instant::now() < end, "not healthy:\n{}", device.log());
            std::thread::sleep(Duration::from_millis(50));
        }
        device
    }

    /// Starts the program and does not wait for it.
    fn spawn(dir: &Path, path: &str, port: u16) -> Self {
        let log = dir.join("log");
        let out = std::fs::File::create(&log).expect("log");
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_pidash"));
        cmd.env_clear()
            .env("PATH", path)
            .env("PORT", port.to_string())
            .env("PIDASH_API_TOKEN", TOKEN)
            .env("https_proxy", "http://127.0.0.1:9")
            .env("http_proxy", "http://127.0.0.1:9")
            .current_dir(dir)
            .stdin(Stdio::null())
            .stdout(out.try_clone().expect("log"))
            .stderr(out);
        for (key, name) in [
            ("HOME", ""),
            ("TMPDIR", ""),
            ("XDG_RUNTIME_DIR", ""),
            ("RUNTIME_DIRECTORY", "run"),
            ("PIDASH_CONFIG", "pidash.toml"),
            ("PIDASH_DB", "broker.db"),
            ("PIDASH_BACKUP_DIR", "backups"),
            ("PIDASH_ASSETS", "assets"),
            ("PIDASH_MEDIA", "media"),
            ("PIDASH_CALENDARS", "calendars.txt"),
            ("PIDASH_UPDATE_DIR", "update"),
        ] {
            cmd.env(key, dir.join(name));
        }
        Device {
            child: cmd.spawn().expect("start the program"),
            base: format!("http://127.0.0.1:{port}"),
            log,
        }
    }

    /// Like [`Self::start`], then set up as by its owner.
    fn with_account(dir: &Path, path: &str) -> Self {
        let device = Self::start(dir, path);
        let (_, shown) = device.get("/api/v1/login/setup-code");
        let mut who: serde_json::Value = serde_json::from_str(&shown).expect("code");
        who["username"] = "owner".into();
        who["password"] = "three odd socks".into();
        let out = Command::new("curl")
            .args(["-s", "--max-time", "10", "--noproxy", "*"])
            .args(["-w", "%{http_code}", "--json", &who.to_string()])
            .arg(format!("{}/api/v1/login/setup", device.base))
            .output()
            .expect("curl");
        assert_eq!(String::from_utf8_lossy(&out.stdout), "204");
        device
    }

    /// Response after all redirects; status 0 = none.
    fn get(&self, path: &str) -> (u16, String) {
        self.get_in(path, "en")
    }

    /// Like [`Self::get`], with the browser's language.
    fn get_in(&self, path: &str, lang: &str) -> (u16, String) {
        let out = Command::new("curl")
            .args(["-sL", "--max-time", "10", "--noproxy", "*"])
            .args(["-w", "\n%{http_code}", "-H"])
            .arg(format!("Accept-Language: {lang}"))
            .args(["-H", &format!("Authorization: Bearer {TOKEN}")])
            .arg(format!("{}{path}", self.base))
            .output()
            .expect("curl");
        let text = String::from_utf8_lossy(&out.stdout);
        let (body, status) = text.rsplit_once('\n').expect("status");
        (status.parse().unwrap_or(0), body.to_string())
    }

    fn log(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }
}

fn tools() -> String {
    std::env::var("PATH").expect("PATH")
}

/// Writes an executable script that stands in for an external tool. A child process does the
/// writing: a descriptor opened for writing here would be inherited by every process another
/// test thread forks at that moment, and until that one reaches its `exec`, starting the script
/// fails with "Text file busy".
fn write_script(path: &Path, body: &str) {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let mut sh = Command::new("sh")
        .args(["-c", r#"cat > "$0" && chmod 755 "$0""#])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = sh.stdin.take().unwrap();
    stdin.write_all(body.as_bytes()).unwrap();
    drop(stdin);
    assert!(sh.wait().unwrap().success(), "{}", path.display());
}

#[test]
fn empty_device_starts_twice_without_errors() {
    let dir = tempfile::tempdir().unwrap();
    // The second start finds what the first one created.
    for round in ["empty", "existing data"] {
        let device = Device::start(dir.path(), &tools());
        let (status, page) = device.get("/");
        assert_eq!(status, 200, "{round}: start page");
        assert!(page.contains("<title>"), "{round}: {page}");
        // The background tasks have finished their first round.
        std::thread::sleep(Duration::from_secs(3));
        assert_eq!(device.get("/healthz").0, 200, "{round}: healthy");
        let log = device.log();
        assert!(
            log.contains("listening on"),
            "{round}: log line missing:\n{log}"
        );
        let bad: Vec<_> = log
            .lines()
            .filter(|l| l.contains("ERROR") || l.contains("panicked"))
            .collect();
        assert!(bad.is_empty(), "{round}: {bad:#?}");
    }
}

/// systemd starts the service again after an exit, but only after a long timeout while it hangs.
#[test]
fn a_port_in_use_ends_the_program() {
    let other = std::net::TcpListener::bind("0.0.0.0:0").unwrap();
    let port = other.local_addr().unwrap().port();
    let dir = tempfile::tempdir().unwrap();
    let mut device = Device::spawn(dir.path(), &tools(), port);
    let end = Instant::now() + Duration::from_secs(20);
    let exit = loop {
        if let Some(exit) = device.child.try_wait().unwrap() {
            break exit;
        }
        assert!(Instant::now() < end, "still running:\n{}", device.log());
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(exit.code(), Some(1), "{}", device.log());
    let log = device.log();
    assert!(log.contains(&format!("0.0.0.0:{port}")), "{log}");
}

#[test]
fn every_rejected_request_is_logged_once() {
    let dir = tempfile::tempdir().unwrap();
    // A calendar that could never be loaded: 503.
    std::fs::write(
        dir.path().join("calendars.txt"),
        "https://calendar.invalid/a.ics\n",
    )
    .unwrap();
    let device = Device::with_account(dir.path(), &tools());
    assert_eq!(device.get("/api/appointments").0, 503);
    let log = device.log();
    let lines: Vec<_> = log
        .lines()
        .filter(|l| l.contains("/api/appointments"))
        .collect();
    assert_eq!(lines.len(), 1, "{lines:#?}");
}

#[test]
fn free_disk_space_needs_no_tool() {
    let dir = tempfile::tempdir().unwrap();
    let device = Device::with_account(dir.path(), "");
    for (path, field) in [
        ("/api/v1/status", "avail_bytes"),
        ("/api/v1/system", "disk_total_gb"),
    ] {
        let (_, body) = device.get(path);
        let json: serde_json::Value = serde_json::from_str(&body).unwrap();
        let disk = json.get("media_disk").unwrap_or(&json);
        assert!(disk[field].as_f64() > Some(0.0), "{path}: {body}");
    }
}

#[test]
fn place_search_asks_in_the_language_of_the_browser() {
    let dir = tempfile::tempdir().unwrap();
    // Stands in for curl and records the address. It knows "Mecca" in Saudi Arabia only in
    // English, and every answer waits until the other question has arrived.
    let (tool, asked) = (dir.path().join("curl"), dir.path().join("asked"));
    let script = r#"#!/bin/sh
case "$*" in *geocoding*) ;; *) exit 7;; esac
echo "$*" >> ASKED
hit() { echo "{\"results\":[{\"name\":\"Mecca\",\"country\":\"$1\",\"latitude\":$2,\"longitude\":1,\"timezone\":\"UTC\",\"population\":$3}]}"; }
case "$*" in
*language=en*) hit "Saudi Arabia" 21 1500000 ;;
*) for i in 1 2 3 4 5 6 7 8 9 10; do grep -q language=en ASKED && hit "United States" 33 8000 && exit; sleep 0.2; done; exit 7 ;;
esac
"#;
    let script = script.replace("ASKED", &format!("'{}'", asked.display()));
    write_script(&tool, &script);
    let device = Device::with_account(dir.path(), &format!("{}:{}", dir.path().display(), tools()));
    // Browser language, languages asked for, hits.
    for (sent, langs, found) in [
        (
            "de-CH,de;q=0.9",
            &["de", "en"][..],
            &["Saudi Arabia", "United States"][..],
        ),
        ("de&count=99", &["en"], &["Saudi Arabia"]),
    ] {
        let _ = std::fs::remove_file(&asked);
        let (status, body) = device.get_in("/api/v1/geocode?q=Mecca", sent);
        assert_eq!(status, 200, "{body}");
        let hits: Vec<serde_json::Value> = serde_json::from_str(&body).unwrap();
        let regions: Vec<_> = hits.iter().map(|h| h["region"].as_str().unwrap()).collect();
        assert_eq!(regions, found, "{sent}");
        let log = std::fs::read_to_string(&asked).unwrap();
        let mut seen: Vec<_> = log
            .lines()
            .map(|l| {
                l.split_once("&language=")
                    .unwrap()
                    .1
                    .split('&')
                    .next()
                    .unwrap()
            })
            .collect();
        seen.sort_unstable();
        assert_eq!(seen, langs, "{sent}");
    }
}
