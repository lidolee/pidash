//! The commands on the device.

use super::*;

/// `pidash key …` and `pidash login-reset` in another process while the service is running.
#[tokio::test]
async fn device_commands_work_without_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("broker.db");
    let why = cli::reset(&path).unwrap_err();
    assert!(why.contains("sudo"), "{why}");
    assert!(!path.exists(), "creates no new database");
    cli::key(&path, &["list"]).unwrap_err();
    assert!(!path.exists(), "neither does a command for keys");

    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "PRAGMA journal_mode=WAL; CREATE TABLE kv(key TEXT PRIMARY KEY, value TEXT NOT NULL);
         CREATE TABLE events(id INTEGER PRIMARY KEY, ts, actor, category, action, detail, result, source);",
    )
    .unwrap();
    let conn = Arc::new(Mutex::new(conn));
    let gate = gate_on(conn, RequestPolicy::default());
    gate.edit(|s| {
        s.owner = Some(Account::new(USER, PASSWORD)?);
        Ok(())
    })
    .unwrap();
    let app = probe(&gate);
    // The service checks every 2 s at most.
    let stop = |key: &str| {
        *gate.loaded.lock() = Instant::now() - RELOAD_EVERY;
        let mut req = wire(build_request(Method::POST, STOP, None));
        let v = format!("Bearer {key}").parse().unwrap();
        req.headers_mut().insert(header::AUTHORIZATION, v);
        status(&app, req)
    };
    let text = cli::key(&path, &["add", "Deck"]).unwrap();
    let key = text.lines().last().unwrap();
    assert_eq!(stop(key).await, 200);
    let list = cli::key(&path, &["list"]).unwrap();
    assert!(list.starts_with("1\tDeck\t") && !list.contains(key));
    let raw = db::kv_get(&gate.db, KV_KEY).unwrap();
    assert!(!raw.contains(key), "only the hash is kept");

    let device = sign_in(&gate);
    assert!(cli::key(&path, &["remove", "2"]).is_err(), "not a key");
    let consent = dir.path().join("calendar-accounts.json");
    std::fs::write(&consent, "x").unwrap();
    let text = cli::reset(&path).unwrap();
    assert!(text.contains("1 API key(s) removed"), "{text}");
    assert!(!consent.exists());
    assert_eq!(stop(key).await, 401, "without an account");
    assert!(gate.find(&hash(&device)).is_none());
    // The way for a new account is clear and nothing else is, not even displaying.
    assert_eq!(gate.state(), State::Setup { walls: false });
    let code = gate.setup_code().unwrap().unwrap();
    let new = ("other", "a new password");
    gate.create(ip(7), &code, new, "A", "en").unwrap();
    assert!(gate.sign_in(ip(7), WHO, None, "A").is_err());
    assert_eq!(stop(key).await, 401, "key of the previous account");
    // From an unreadable state, too.
    db::try_kv_set(&gate.db, KV_KEY, "{broken").unwrap();
    cli::reset(&path).unwrap();
    let g = gate_on(gate.db.clone(), RequestPolicy::default());
    assert_eq!(g.state(), State::Setup { walls: false });
    // Without an account it changes nothing for wall displays in use.
    db::try_kv_set(
        &g.db,
        KV_KEY,
        r#"{"enabled":false,"last_id":0,"clients":[]}"#,
    )
    .unwrap();
    cli::key(&path, &["add", "Desk"]).unwrap();
    let text = cli::reset(&path).unwrap();
    assert!(text.contains("API keys were kept"), "{text}");
    let g = gate_on(gate.db.clone(), RequestPolicy::default());
    assert_eq!(g.state(), State::Setup { walls: true });
    assert_eq!(g.clients().len(), 1);
}

#[test]
fn keys_can_be_removed_on_the_device() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("broker.db");
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch("CREATE TABLE kv(key TEXT PRIMARY KEY, value TEXT NOT NULL);")
        .unwrap();
    cli::key(&path, &["add", "Deck"]).unwrap();
    let list = cli::key(&path, &["list"]).unwrap();
    assert!(list.contains("not active: create your account"), "{list}");

    cli::key(&path, &["remove", "1"]).unwrap();
    assert_eq!(cli::key(&path, &["list"]).unwrap(), "No keys.");
    let code = cli::code_text(br#"{"code":"01234567"}"#).unwrap();
    assert!(code.starts_with("Setup code: 0123 4567\n"));
    assert!(!code.contains('█'), "no QR code without an address");
    let url = br#"{"code":"01234567","url":"http://192.168.1.20/login#code=01234567"}"#;
    assert!(cli::code_text(url).unwrap().contains('█'));
    let why = cli::code_text(br#"{"error":{"message":"No."}}"#);
    assert_eq!(why.unwrap_err(), "No.");
    assert!(cli::code_text(b"").unwrap_err().contains("running"));
    // A service that was taken over must not control the terminal of root.
    let evil = cli::code_text(br#"{"code":"\u001b[2J1234"}"#);
    assert!(evil.unwrap_err().contains("running"));
    let evil = cli::code_text(br#"{"error":{"message":"\u001b]52;c;eA\u0007\u009b2J\nNo."}}"#);
    assert_eq!(evil.unwrap_err(), "]52;c;eA2JNo.");
    assert!(cli::key(&path, &["add"]).unwrap_err().starts_with("Usage"));
}

/// `sudo` hides the environment of the service, so its port comes from the unit.
#[test]
fn the_port_is_the_one_of_the_service() {
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("port.sh");
    std::fs::write(&script, "pidash_port() { echo 8080; }").unwrap();
    assert_eq!(cli::service_port(&script), 8080);
    assert_eq!(cli::service_port(&dir.path().join("missing")), 80);
}

/// `pidash login-reset --help` used to remove the account, `key add --help` created a key.
#[test]
fn asking_for_help_runs_nothing() {
    let told = |line: &str| cli::only_told(&line.split(' ').collect::<Vec<_>>());
    for line in ["login-reset --help", "login-reset -h", "key add --help"] {
        assert!(told(line).unwrap().unwrap().starts_with("Usage"), "{line}");
    }
    assert!(told("login-reset now").unwrap().is_err());
    assert!(told("setup-code x").unwrap().is_err());
    for line in ["login-reset", "setup-code", "key list", "key add Deck"] {
        assert!(told(line).is_none(), "{line}");
    }
}

#[test]
fn unknown_command_starts_no_server() {
    let run = |a: &[&str]| super::cli::run(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>());
    assert_eq!(run(&[]), None, "without a command the server runs");
    assert_eq!(run(&["--help"]), Some(0));
    assert_eq!(run(&["--version"]), Some(0));
    assert_eq!(run(&["setupcode"]), Some(1), "typo");
}
