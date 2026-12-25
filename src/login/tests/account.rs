//! Creating the account, signing in and out, the password.

use super::*;
use crate::google::tests::{ACCESS, CLIENT_ID, CLIENT_SECRET, REFRESH};

#[tokio::test]
async fn sign_in_control_sign_out() {
    let (app, _fake) = new_app().await;
    let b = Browser::new(&app);
    // In upper case it is the same name.
    let r = b
        .post(LOGIN, json!({"username": " Owner", "password": PASSWORD}))
        .await;
    assert_eq!(r.status, 204, "{}", r.body);
    assert_eq!(r.headers[header::CACHE_CONTROL], "no-store");

    let mut want = json!({"setup": false, "first_start": false, "signed_in": false, "username": null, "problem": null});
    assert_eq!(Browser::new(&app).get(LOGIN).await.body, want);
    want["signed_in"] = json!(true);
    want["username"] = json!(USER);
    assert_eq!(b.get(LOGIN).await.body, want);
    assert_eq!(b.post(STOP, json!({})).await.status, 200);
    let list = b.get(CLIENTS).await.body;
    assert_eq!(list["clients"][0]["name"], "Chrome on Windows");
    assert_eq!(list["clients"][0]["current"], true);

    // Signing out and removing oneself from the list both end the session.
    let own = format!(
        "{CLIENTS}/{}",
        list["clients"][0]["id"].as_u64().unwrap() + 1
    );
    for (m, path) in [
        (Method::POST, "/api/v1/login/logout"),
        (Method::DELETE, own.as_str()),
    ] {
        let old = b.session().unwrap();
        assert_eq!(b.go(m, path, json!({})).await.status, 204);
        assert!(b.session().is_none());
        b.jar.lock().push(("pidash_device".into(), old));
        let r = b.post(STOP, json!({})).await;
        assert_eq!(r.status, 401, "no longer valid on the server either");
        b.sign_in().await;
    }
}

/// First start: nothing works without the code from the device, and afterwards there is exactly one
/// account.
#[tokio::test]
async fn first_start_needs_the_code_from_the_device() {
    let app = app_with(fake::google(), |c| new_database(c).unwrap());
    let b = Browser::new(&app);
    assert_eq!(b.get(LOGIN).await.body["setup"], true);
    assert_eq!(location(&b.get("/").await), "/login?screen");
    assert_eq!(b.post(STOP, json!({})).await.status, 401);
    assert_eq!(b.get("/api/today").await.status, 401);
    assert_eq!(b.sign_in().await.status, 409);
    assert_eq!(b.post(SCREEN, json!({})).await.status, 409);

    // Only the device sees the code: not the network, no proxy, no foreign site.
    assert_eq!(b.get(SETUP_CODE).await.status, 401);
    for (name, value) in [
        ("x-forwarded-for", "10.0.0.7"),
        ("forwarded", "for=10.0.0.7"),
        ("x-real-ip", "10.0.0.7"),
        ("via", "1.1 proxy"),
        ("host", LAN_HOST),
        ("origin", "http://evil.example"),
        ("origin", "chrome-extension://abc"),
        ("sec-fetch-site", "cross-site"),
    ] {
        let mut req = build_request(Method::GET, SETUP_CODE, None);
        req.headers_mut().insert(name, value.parse().unwrap());
        let r = send(&app.router, req).await;
        assert!([401, 403].contains(&r.status.as_u16()), "{name}: {value}");
        assert!(r.body["code"].is_null());
    }
    let r = code_on_device(&app).await;
    assert_eq!(r.headers[header::CACHE_CONTROL], "no-store");
    let code = r.body["code"].as_str().unwrap().to_string();

    // Wrong code, bad password, foreign site.
    let r = b.post(SETUP, setup("x")).await;
    assert_eq!(
        (r.status.as_u16(), &r.body["error"]["code"]),
        (403, &json!("wrong_login"))
    );
    let mut short = setup(&code);
    short["password"] = json!("short");
    assert_eq!(b.post(SETUP, short).await.status, 400);
    let mut req = b.request(Method::POST, SETUP, Some(setup(&code)));
    let evil = HeaderValue::from_static("http://evil.example");
    req.headers_mut().insert(header::ORIGIN, evil);
    assert_eq!(send(&app.router, req).await.status, 403);
    assert_eq!(b.get(LOGIN).await.body["setup"], true);

    assert_eq!(b.post(SETUP, setup(&code)).await.status, 204);
    assert_eq!(b.get(LOGIN).await.body["username"], USER);
    assert_eq!(b.post(STOP, json!({})).await.status, 200);
    // Too late: the same code creates no second account, and there is no new one.
    let late = Browser::new(&app);
    late.from.set(8);
    assert_eq!(late.post(SETUP, setup(&code)).await.status, 409);
    assert_eq!(code_on_device(&app).await.status, 409);
    assert_eq!(late.sign_in().await.status, 204);
}

#[tokio::test]
async fn setup_code_cannot_be_guessed() {
    let g = gate_on(db::open_in_memory(), RequestPolicy::default());
    let code = g.setup_code().unwrap().unwrap();
    for from in 7..20 {
        for _ in 0..tries::PER_IP {
            let r = g.create(ip(from), "x", WHO, "A", "en");
            assert!(matches!(r, Err(Denied::Wrong)));
        }
        let r = g.create(ip(from), &code, WHO, "A", "en");
        assert!(matches!(r, Err(Denied::Later)), "the address is locked out");
    }
    // The owner still gets in, with the same code.
    assert_eq!(g.setup_code().unwrap().unwrap(), code);
    assert!(g.create(ip(20), &code, WHO, "A", "en").is_ok());
}

/// Two at once with the same code: one wins.
#[test]
fn concurrent_setup_creates_only_one_account() {
    let g = gate_on(db::open_in_memory(), RequestPolicy::default());
    let code = g.setup_code().unwrap().unwrap();
    let ok: usize = std::thread::scope(|s| {
        let one = |n: u8| {
            let (g, code) = (&g, &code);
            s.spawn(move || g.create(ip(n), code, WHO, "A", "en").is_ok())
        };
        let all: Vec<_> = (1..9).map(one).collect();
        all.into_iter()
            .map(|t| usize::from(t.join().unwrap()))
            .sum()
    });
    assert_eq!((ok, g.clients().len()), (1, 1));
}

/// A device already in use: after the account comes what is missing, the old keys first.
#[tokio::test]
async fn after_the_account_comes_what_is_missing() {
    let app = app_with(fake::google(), |c| {
        let mut s = Stored::default();
        s.add(Kind::Key, "Stream Deck", hash("k"), None).unwrap();
        write(c, &s).unwrap();
    });
    let b = Browser::new(&app);
    let code = code_on_device(&app).await.body["code"].clone();
    let code = code.as_str().unwrap();
    assert_eq!(b.post(SETUP, setup(code)).await.status, 204);
    assert_eq!(location(&b.get("/home").await), "/start");
    let r = b.get("/api/v1/start").await.body;
    assert_eq!(r["step"], "keys");
    let want = ["keys", "sound", "calendar", "screens", "devices", "ready"];
    assert_eq!(r["steps"], json!(want), "the place is already set");
}

#[tokio::test]
async fn changing_the_password_signs_out_the_others() {
    let (app, _fake) = new_app().await;
    let (b, other) = (Browser::new(&app), Browser::new(&app));
    b.sign_in().await;
    other.sign_in().await;
    let old = b.session().unwrap();
    let path = "/api/v1/login/password";
    let body = |current: &str, new: &str| json!({"current": current, "new": new});
    let nobody = Browser::new(&app);
    let r = nobody.post(path, body(PASSWORD, "new password")).await;
    assert_eq!(r.status, 401);
    let r = b.post(path, body("wrong", "new password")).await;
    assert_eq!(r.body["error"]["code"], "wrong_login");
    assert_eq!(b.post(path, body(PASSWORD, "short")).await.status, 400);
    assert_eq!(b.session().as_ref(), Some(&old));
    let r = b.post(path, body(PASSWORD, "new password")).await;
    assert_eq!(r.status, 204);
    assert_eq!(b.post(STOP, json!({})).await.status, 200);
    assert_ne!(b.session(), Some(old));
    assert_eq!(other.post(STOP, json!({})).await.status, 401);
    assert_eq!(other.sign_in().await.status, 403, "old password");
}

/// No device locks out another, and whoever is signed in notices nothing.
#[tokio::test]
async fn failed_attempts_lock_out_only_their_own_address() {
    let (app, _fake) = new_app().await;
    let b = Browser::new(&app);
    b.sign_in().await;
    let evil = Browser::new(&app);
    let mut said = Vec::new();
    for n in 0..tries::PER_IP {
        // Wrong name or wrong password: the same answer.
        let user = if n % 2 == 0 { USER } else { "other" };
        let password = if n % 2 == 0 { "wrong" } else { PASSWORD };
        let body = json!({"username": user, "password": password});
        let r = evil.post(LOGIN, body).await;
        assert_eq!(r.status, 403);
        said.push(r.body);
    }
    said.dedup();
    assert_eq!(said.len(), 1);
    let r = evil.sign_in().await;
    assert_eq!(
        (r.status.as_u16(), &r.body["error"]["code"]),
        (429, &json!("too_many_requests"))
    );
    assert_eq!(b.post(STOP, json!({})).await.status, 200);
    // Another address still gets in.
    let other = Browser::new(&app);
    other.from.set(9);
    assert_eq!(other.sign_in().await.status, 204);
}

/// Nothing secret in responses, database or log.
#[tokio::test]
async fn secrets_stay_secret() {
    #[derive(Clone, Default)]
    struct Log(Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for Log {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().extend(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let log = Log::default();
    let writer = log.clone();
    // For the whole test run: set per thread only, it would miss lines whose call site another
    // test reaches first.
    let all = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(move || writer.clone())
        .finish();
    tracing::subscriber::set_global_default(all).expect("only once");
    tracing::callsite::rebuild_interest_cache();
    let (app, fake) = new_app().await;
    let b = Browser::new(&app);
    b.sign_in().await;
    let path = "/api/v1/login/confirm";
    b.post(path, json!({"password": "mistyped secret"})).await;
    assert_eq!(b.connect(&fake).await, "connected");
    let setup_gate = gate_on(db::open_in_memory(), RequestPolicy::default());
    let code = format!("\"{}\"", setup_gate.setup_code().unwrap().unwrap());
    let list = json!({"items": [{"id": "me@example.org", "summary": "Me"}]});
    let pages = [("list", 200, list), ("me@example.org", 401, json!({}))];
    for (id, status, body) in pages {
        let mut s = fake.script.lock();
        s.calendars.insert(id.into(), vec![(status, body)]);
    }
    // 401 discards the access token, and Google does not issue another one.
    plugins::calendar_tests::poll_all(&plugins::calendar_of(&app.state)).await;
    fake.script.lock().refresh_error = Some((400, "invalid_grant"));
    plugins::calendar_tests::poll_all(&plugins::calendar_of(&app.state)).await;
    let mut seen = String::new();
    for path in [
        "/api/v1/profile/connections",
        LOGIN,
        CLIENTS,
        "/api/v1/events",
        "/api/settings",
    ] {
        let r = b.get(path).await;
        assert_eq!(r.status, 200, "{path}");
        seen += &r.body.to_string();
    }
    assert!(seen.contains(r#""reconnect":true"#) && seen.contains("me@example.org"));
    {
        let conn = app.state.db.lock();
        let mut q = conn.prepare("SELECT key || value FROM kv").unwrap();
        let rows = q.query_map([], |r| r.get::<_, String>(0)).unwrap();
        rows.for_each(|r| seen += &r.unwrap());
    }
    let log = String::from_utf8(log.0.lock().clone()).unwrap();
    assert!(log.contains("not renewed"), "the log is being captured");
    let session = b.session().unwrap();
    let typed = [PASSWORD, "mistyped secret", &code];
    for secret in [CLIENT_ID, CLIENT_SECRET, REFRESH, ACCESS, &session]
        .into_iter()
        .chain(typed)
    {
        assert!(!seen.contains(secret) && !log.contains(secret), "{secret}");
    }
}
