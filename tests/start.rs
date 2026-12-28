//! Starts the built program on an empty device: the startup sequence (`main.rs`) runs as shipped,
//! and with it every background task that begins at once. Rounds with a first delay (backup,
//! tidying, update check) lie beyond these tests. No network: every outgoing request ends at a
//! proxy that does not exist.

use std::path::{Path, PathBuf};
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
        // Time for the background tasks that begin at once.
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
    // Setting up erases the calendars of a previous owner, so connect one afterwards.
    drop(Device::with_account(dir.path(), &tools()));
    // A calendar that could never be loaded: 503.
    let link =
        r#"{"id":"1","provider":"other","kind":"link","url":"https://calendar.invalid/a.ics"}"#;
    std::fs::write(
        dir.path().join("calendar-accounts.json"),
        format!(r#"{{"accounts":[{link}]}}"#),
    )
    .unwrap();
    let device = Device::start(dir.path(), &tools());
    assert_eq!(device.get("/api/appointments").0, 503);
    let log = device.log();
    let lines: Vec<_> = log
        .lines()
        .filter(|l| l.contains("/api/appointments"))
        .collect();
    assert_eq!(lines.len(), 1, "{lines:#?}");
}

/// Calendars are connected in the app only: the list of links older versions read, here where
/// they looked by default, adds none.
#[test]
fn a_file_with_calendar_links_is_not_read() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("calendars.txt"),
        "https://calendar.invalid/a.ics\n",
    )
    .unwrap();
    let device = Device::with_account(dir.path(), &tools());
    let end = Instant::now() + Duration::from_secs(10);
    // 503 only until the connections have been read for the first time.
    let (status, body) = loop {
        let answer = device.get("/api/appointments");
        if answer.0 != 503 || Instant::now() > end {
            break answer;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!((status, body.as_str()), (200, "[]"), "{}", device.log());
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

/// A device whose `curl` answers questions about places like `script`, which sees the name and the
/// address in `$*`. The address of each question is recorded in the returned file.
fn with_places(dir: &Path, script: &str) -> (Device, PathBuf) {
    let asked = dir.join("asked");
    let head = r#"#!/bin/sh
case "$*" in *geocoding*) ;; *) exit 7;; esac
echo "$*" >> ASKED
hit() { echo "{\"results\":[{\"name\":\"$1\",\"country_code\":\"$2\",\"feature_code\":\"PPL\",\"latitude\":$3,\"longitude\":1,\"timezone\":\"UTC\",\"population\":$4}]}"; exit; }
"#;
    let head = head.replace("ASKED", &format!("'{}'", asked.display()));
    write_script(&dir.join("curl"), &format!("{head}{script}\necho '{{}}'\n"));
    let device = Device::with_account(dir, &format!("{}:{}", dir.display(), tools()));
    let _ = std::fs::remove_file(&asked);
    (device, asked)
}

/// Names of the places found for `query`, asked from a browser in `lang`.
fn found(device: &Device, query: &str, lang: &str) -> Vec<String> {
    let (status, body) = device.get_in(&format!("/api/v1/geocode?q={query}"), lang);
    assert_eq!(status, 200, "{body}");
    let hits: Vec<serde_json::Value> = serde_json::from_str(&body).unwrap();
    let name = |h: &serde_json::Value| h["name"].as_str().unwrap().to_string();
    hits.iter().map(name).collect()
}

#[test]
fn place_search_asks_in_the_language_of_the_browser() {
    let dir = tempfile::tempdir().unwrap();
    // It knows "Mecca" in Saudi Arabia only in English, and the answer in German waits until the
    // other question has arrived.
    let script = r#"
case "$*" in
*language=en*) hit "Mecca" SA 21 1500000 ;;
*language=de*) for i in 1 2 3 4 5 6 7 8 9 10; do grep -q language=en ASKED && hit "Mecca" US 33 8000; sleep 0.2; done; exit 7 ;;
esac"#;
    let asked = dir.path().join("asked").display().to_string();
    let (device, asked) = with_places(dir.path(), &script.replace("ASKED", &asked));
    for (sent, langs, places) in [
        ("de-CH,de;q=0.9", &["de", "en"][..], 2),
        ("de&count=99", &["en"], 1),
    ] {
        let _ = std::fs::remove_file(&asked);
        assert_eq!(found(&device, "Mecca", sent).len(), places, "{sent}");
        let log = std::fs::read_to_string(&asked).unwrap();
        let lang = |l: &str| l.split_once("&language=").unwrap().1[..2].to_string();
        let mut seen: Vec<_> = log.lines().map(lang).collect();
        seen.sort_unstable();
        seen.dedup(); // once more for the own country
        assert_eq!(seen, langs, "{sent}");
    }
}

/// Ctrl-C while a page is open: its event stream never ends by itself.
#[test]
fn an_open_page_does_not_hold_up_the_end() {
    let dir = tempfile::tempdir().unwrap();
    let mut device = Device::with_account(dir.path(), &tools());
    let mut page = Command::new("curl")
        .args(["-sN", "--max-time", "60", "--noproxy", "*"])
        .args(["-H", &format!("Authorization: Bearer {TOKEN}")])
        .args(["-D", dir.path().join("head").to_str().unwrap()])
        .args(["-o", "/dev/null"])
        .arg(format!("{}/api/v1/audio/events", device.base))
        .spawn()
        .expect("curl");
    let head = || std::fs::read_to_string(dir.path().join("head")).unwrap_or_default();
    let end = Instant::now() + Duration::from_secs(20);
    while !head().contains("text/event-stream") {
        assert!(Instant::now() < end, "no stream: {}", head());
        std::thread::sleep(Duration::from_millis(50));
    }
    let exit = ended_by(&mut device, "-INT");
    let _ = page.kill();
    let _ = page.wait();
    assert_eq!(exit.code(), Some(0), "{}", device.log());
}

/// Sends the signal and waits for the end of the program.
fn ended_by(device: &mut Device, signal: &str) -> std::process::ExitStatus {
    let pid = device.child.id().to_string();
    let asked = Command::new("kill").args([signal, &pid]).status();
    assert!(asked.expect("kill").success());
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(exit) = device.child.try_wait().unwrap() {
            return exit;
        }
        assert!(Instant::now() < end, "still running:\n{}", device.log());
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// What the program has stored under `key` (table `kv` of its database).
fn stored(dir: &Path, key: &str) -> Option<String> {
    let db = rusqlite::Connection::open(dir.join("broker.db")).expect("database");
    let value = db.query_row("SELECT value FROM kv WHERE key=?1", [key], |r| r.get(0));
    match value {
        Err(rusqlite::Error::QueryReturnedNoRows) => None,
        value => Some(value.expect("kv")),
    }
}

/// systemd stops and restarts the service with SIGTERM: the program ends by itself and stores the
/// state of the player on its way out, instead of being cut off. On an empty device no song
/// plays, so there is no position to store; what the saving leaves then is that the music was not
/// paused, which nothing writes while the program runs.
#[test]
fn a_stop_by_systemd_is_an_orderly_end() {
    let dir = tempfile::tempdir().unwrap();
    let mut device = Device::start(dir.path(), &tools());
    assert_eq!(stored(dir.path(), "ambient_paused"), None);
    let exit = ended_by(&mut device, "-TERM");
    assert_eq!(exit.code(), Some(0), "{}", device.log());
    let paused = stored(dir.path(), "ambient_paused");
    assert_eq!(paused.as_deref(), Some("0"), "{}", device.log());
}

/// The provider finds "Zurigo" only in Italian, no "Zuerich", and nothing with a letter missing.
#[test]
fn place_search_finds_other_languages_and_spellings() {
    let dir = tempfile::tempdir().unwrap();
    let script = r#"
case "$*" in
*name=Zurigo*language=it*) hit Zurigo CH 47.3 415367 ;;
*name=Zürich*) hit Zürich CH 47.3 415367 ;;
*name=Win\ *) hit Winterthur CH 47.5 111840 ;;
*name=Winterthur*) hit Winterthur CH 47.5 111840 ;;
*name=8400*) hit Winterthur CH 47.5 111840 ;;
esac"#;
    let (device, asked) = with_places(dir.path(), script);
    for (typed, place) in [
        ("Zurigo", "Zurigo"),
        ("Zuerich", "Zürich"),
        ("Wintertur", "Winterthur"),
        ("8400", "Winterthur"),
        ("8400%20Winterthur", "Winterthur"),
    ] {
        let query = format!("{typed}&zone=Europe/Zurich");
        assert_eq!(found(&device, &query, "de-CH"), [place], "{typed}");
    }
    assert!(found(&device, "Xyzxyz&zone=nowhere", "de-CH").is_empty());
    let log = std::fs::read_to_string(&asked).unwrap();
    assert!(!log.contains("nowhere"), "the zone stays here: {log}");
}

#[test]
fn place_search_without_internet_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let (device, asked) = with_places(dir.path(), "exit 6");
    let (status, body) = device.get("/api/v1/geocode?q=Lugano");
    let body: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        (status, &body["error"]["code"]),
        (503, &"place_down".into())
    );
    let log = std::fs::read_to_string(&asked).unwrap();
    assert!(log.lines().count() <= 2, "no further rounds: {log}");
}

/// The page gives up its question as soon as someone types on; the processes for it must not pile up.
#[test]
fn a_place_search_given_up_ends_its_questions() {
    let dir = tempfile::tempdir().unwrap();
    let pids = dir.path().join("pids");
    let script = format!("echo $$ >> '{}'; exec sleep 60", pids.display());
    let (device, _) = with_places(dir.path(), &script);
    let mut page = Command::new("curl")
        .args(["-s", "--max-time", "30", "--noproxy", "*", "-H"])
        .arg(format!("Authorization: Bearer {TOKEN}"))
        .arg(format!("{}/api/v1/geocode?q=Lugano", device.base))
        .stdout(Stdio::null())
        .spawn()
        .expect("curl");
    let running = || -> Vec<String> {
        let all = std::fs::read_to_string(&pids).unwrap_or_default();
        let alive = |pid: &&str| Path::new("/proc").join(pid).exists();
        all.lines().filter(alive).map(String::from).collect()
    };
    let within = |secs, done: &dyn Fn() -> bool| {
        let end = Instant::now() + Duration::from_secs(secs);
        while !done() {
            assert!(Instant::now() < end, "still running: {:?}", running());
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    within(10, &|| !running().is_empty());
    page.kill().unwrap();
    page.wait().unwrap();
    within(5, &|| running().is_empty());
}

/// Someone sets up a new device in German: the wall speaks German too, without a further question.
#[test]
fn the_wall_takes_the_language_of_the_first_setup() {
    let dir = tempfile::tempdir().unwrap();
    let device = Device::with_account(dir.path(), "");
    let step = |step: &str, lang: &str| {
        let out = Command::new("curl")
            .args(["-sf", "--max-time", "10", "--noproxy", "*"])
            .args(["--json", &format!(r#"{{"step":"{step}"}}"#), "-H"])
            .arg(format!("Accept-Language: {lang}"))
            .args(["-H", &format!("Authorization: Bearer {TOKEN}")])
            .arg(format!("{}/api/v1/start", device.base))
            .output()
            .expect("curl");
        assert!(out.status.success(), "{step}: {}", device.log());
        let settings = device.get("/api/settings").1;
        let settings: serde_json::Value = serde_json::from_str(&settings).expect("settings");
        settings["screen_language"].as_str().unwrap().to_string()
    };
    assert_eq!(step("sound", "de-CH"), "de", "{}", device.log());
    assert_eq!(step("done", "de-CH"), "de", "{}", device.log());
    // Finished: opening the setup in another language changes nothing.
    assert_eq!(step("place", "en"), "de", "{}", device.log());
}
