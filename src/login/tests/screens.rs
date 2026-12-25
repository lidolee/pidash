//! Wall displays: before the first account, pairing, and the browser extension on them.

use super::*;

/// A device in use without an account after the update: the wall display keeps working until there is
/// an account; nobody can control it until then.
#[tokio::test]
async fn wall_displays_keep_working_after_the_update() {
    let app = app_with(fake::google(), |_| ());
    let wall = Browser::new(&app);
    assert_eq!(wall.get("/").await.status, 200);
    for path in SCREEN_READS.iter().filter(|p| !p.ends_with("/events")) {
        let r = wall.get(path).await;
        assert!(
            ![401, 403].contains(&r.status.as_u16()),
            "{path}: {}",
            r.body
        );
    }
    // The extension on the screen needs no token yet.
    let r = wall.post(FRAME, json!({})).await;
    assert_eq!((r.status.as_u16(), &r.body["token"]), (200, &Value::Null));
    for path in [
        STOP,
        SCREENS,
        "/api/v1/backup/restore",
        "/api/v1/devices/hue",
    ] {
        assert_eq!(wall.post(path, json!({})).await.status, 401, "{path}");
    }
    assert_eq!(wall.get("/api/settings").await.status, 401);
    assert_eq!(location(&wall.get("/home").await), "/login?next=/home");
    let req = wall.request(Method::GET, "/api/v1/audio/events", None);
    let events = app.router.clone().oneshot(req).await.unwrap();
    assert_eq!(events.status(), 200);

    let code = code_on_device(&app).await.body["code"].clone();
    let b = Browser::new(&app);
    b.from.set(8);
    let r = b.post(SETUP, setup(code.as_str().unwrap())).await;
    assert_eq!(r.status, 204);
    // From now on the wall display must be paired; its stream ends so that it notices.
    let body = axum::body::to_bytes(events.into_body(), 1 << 20);
    let end = tokio::time::timeout(Duration::from_secs(5), body).await;
    assert!(end.expect("stream ends").is_ok());
    assert_eq!(wall.get("/api/today").await.status, 401);
    assert_eq!(location(&wall.get("/").await), "/login?screen");
}

#[tokio::test]
async fn screen_pair_display_remove() {
    let (app, _fake) = new_app().await;
    let (wall, b) = (Browser::new(&app), Browser::new(&app));
    b.sign_in().await;
    assert_eq!(wall.screen_state().await, "expired");
    let r = wall.post(SCREEN, json!({})).await;
    let code = r.body["code"].as_str().unwrap().to_string();
    let left = r.body["expires"].as_i64().unwrap() - db::now();
    assert!((595..=601).contains(&left));
    assert_eq!(wall.screen_state().await, "waiting");
    assert_eq!(wall.get("/api/today").await.status, 401);
    // The assistant learns that one is waiting, but not the code; the screen learns nothing.
    assert_eq!(b.get(SCREENS).await.body, json!({"waiting": 1}));
    assert_eq!(wall.get(SCREENS).await.status, 401);

    let confirm = |code: &str| {
        let body = json!({"code": code, "name": "Café"});
        b.go(Method::POST, SCREENS, body)
    };
    assert_eq!(confirm("x").await.status, 404);
    let own = wall.post(SCREENS, json!({"code": code, "name": "x"})).await;
    assert_eq!(own.status, 401);
    assert_eq!(confirm(&code).await.status, 204);
    assert_eq!(confirm(&code).await.status, 404, "only once");
    assert_eq!(b.get(SCREENS).await.body, json!({"waiting": 0}));
    // Knowing just the code gains nothing.
    assert_eq!(Browser::new(&app).screen_state().await, "expired");
    assert_eq!(wall.screen_state().await, "ok");
    assert_eq!(wall.get("/api/today").await.status, 200);
    assert_eq!(wall.get("/").await.status, 200);
    assert_eq!(wall.post(STOP, json!({})).await.status, 403);
    assert_eq!(location(&wall.get("/home").await), "/login?next=/home");
    assert_eq!(wall.get(LOGIN).await.body["signed_in"], false);

    // As a frame on sunrisetv.ch: the cookie is missing there, the extension supplies the token.
    let r = wall.post(FRAME, json!({})).await;
    let frame = r.body["token"].as_str().unwrap().to_string();
    let framed = |path: &str, frame: &str| {
        let mut req = wire(build_request(Method::GET, path, None));
        let h = req.headers_mut();
        let site = HeaderValue::from_static("cross-site");
        h.insert("sec-fetch-site", site);
        let v = format!("Bearer {frame}").parse().unwrap();
        h.insert(header::AUTHORIZATION, v);
        send(&app.router, req)
    };
    assert_eq!(framed("/?sunrise=1", &frame).await.status, 200);
    let other = frame.replacen('.', "0.", 1);
    for wrong in ["", "1.", ".", &frame[..frame.len() - 1], &other] {
        assert_eq!(framed("/?sunrise=1", wrong).await.status, 303, "{wrong}");
    }

    // Removed: the open event stream ends as well.
    let req = wall.request(Method::GET, "/api/v1/audio/events", None);
    let events = app.router.clone().oneshot(req).await.unwrap();
    assert_eq!(events.status(), 200);
    let list = b.get(CLIENTS).await.body;
    let c = &list["clients"][1];
    assert_eq!((&c["kind"], &c["name"]), (&json!("screen"), &json!("Café")));
    let path = format!("{CLIENTS}/{}", c["id"]);
    let r = b.go(Method::DELETE, &path, json!({})).await;
    assert_eq!(r.status, 204);
    assert!(b.session().is_some(), "only the screen is gone");
    assert_eq!(wall.get("/api/today").await.status, 401);
    let r = framed("/?sunrise=1", &frame).await;
    assert_eq!(r.status, 303, "ends with the session");
    let body = axum::body::to_bytes(events.into_body(), 1 << 20);
    let end = tokio::time::timeout(Duration::from_secs(5), body).await;
    assert!(end.expect("stream ends").is_ok());
}

/// The code belongs to the screen that requested it: its cookie alone pairs nothing.
#[tokio::test]
async fn pairing_is_only_valid_for_the_address_of_the_screen() {
    let (app, _fake) = new_app().await;
    let (wall, b) = (Browser::new(&app), Browser::new(&app));
    b.sign_in().await;
    wall.from.set(20);
    let code = wall.post(SCREEN, json!({})).await.body["code"].clone();
    let thief = Browser::new(&app);
    *thief.jar.lock() = wall.jar.lock().clone();
    assert_eq!(thief.screen_state().await, "expired");
    let r = b.post(SCREENS, json!({"code": code})).await;
    assert_eq!(r.status, 204);
    assert_eq!(thief.screen_state().await, "expired");
    assert_eq!(wall.screen_state().await, "ok");
    assert_eq!(wall.get("/api/today").await.status, 200);
}

#[tokio::test]
async fn screen_codes_cannot_be_guessed() {
    let (app, _fake) = new_app().await;
    let b = Browser::new(&app);
    b.sign_in().await;
    let r = Browser::new(&app).post(SCREEN, json!({})).await;
    for _ in 0..tries::PER_IP {
        let r = b.post(SCREENS, json!({"code": ""})).await;
        assert_eq!(r.status, 404);
    }
    let right = json!({"code": r.body["code"]});
    assert_eq!(b.post(SCREENS, right).await.status, 429);
}

/// The version from before the accounts sends no token, so it is refused and shows nothing. Its
/// refused report is the only sign the owner can be told about.
#[tokio::test]
async fn an_extension_without_a_token_on_a_paired_screen_is_noticed() {
    let g = gate(RequestPolicy::default());
    let s = secrets(&g);
    let app = probe(&g);
    let later = || Instant::now() + Duration::from_secs(120);
    let stale = || g.extensions.stale(later());
    let report = |path: &str, from: u8, bearer: Option<&str>| {
        let mut req = wire_from(build_request(Method::POST, path, None), ip(from));
        let mut set = |k: &'static str, v: &str| req.headers_mut().insert(k, v.parse().unwrap());
        set("origin", "chrome-extension://abc");
        if let Some(b) = bearer {
            set("authorization", &format!("Bearer {b}"));
        }
        status(&app, req)
    };
    const CHANNELS: &str = "/api/v1/sunrise/channels";
    // Someone else's device, another request, another extension with a wrong key.
    for n in 20..200 {
        assert_eq!(report(CHANNELS, n, None).await, 401);
    }
    assert_eq!(report(STOP, 7, None).await, 401);
    assert_eq!(report(CHANNELS, 7, Some("x")).await, 401);
    assert!(stale().is_empty());

    assert_eq!(report(CHANNELS, 7, None).await, 401);
    assert_eq!(stale(), ["Wall"]);
    // The new one works.
    assert_eq!(report(CHANNELS, 7, Some(&s.frame)).await, 200);
    assert!(stale().is_empty());

    // The screen is removed: nothing left to restart.
    report(CHANNELS, 7, None).await;
    assert_eq!(stale(), ["Wall"]);
    let id = g.find(&hash(&s.screen)).unwrap().id;
    g.remove(id).unwrap();
    assert!(stale().is_empty());
}

/// The report comes from the wall page, with the cookie of the screen.
#[tokio::test]
async fn an_extension_that_reports_a_current_version_is_fine_again() {
    let (app, _fake) = new_app().await;
    let (wall, b) = (Browser::new(&app), Browser::new(&app));
    b.sign_in().await;
    const REPORT: &str = "/api/v1/sunrise/extension";
    let old = json!({"version": "1.1.0"});
    assert_eq!(wall.post(REPORT, old.clone()).await.status, 401);
    let code = wall.post(SCREEN, json!({})).await.body["code"].clone();
    let r = b.post(SCREENS, json!({"code": code, "name": "Hall"})).await;
    assert_eq!(r.status, 204);
    assert_eq!(wall.screen_state().await, "ok");
    let stale = |hours: u64| {
        let at = Instant::now() + Duration::from_secs(hours) * 3600;
        app.state.infra.extensions.stale(at)
    };
    let r = wall.post(REPORT, json!({"version": "x"})).await;
    assert_eq!(r.status, 400);

    let mut req = wire(build_request(
        Method::POST,
        "/api/v1/sunrise/channels",
        None,
    ));
    let origin = HeaderValue::from_static("chrome-extension://abc");
    req.headers_mut().insert(header::ORIGIN, origin);
    assert_eq!(send(&app.router, req).await.status, 401);
    assert_eq!(stale(1), ["Hall"]);
    assert_eq!(wall.post(REPORT, old).await.body, json!({"update": true}));
    assert!(stale(1).is_empty(), "it updates itself");
    let r = wall.post(REPORT, json!({"version": "99.0"})).await;
    assert_eq!(r.body, json!({"update": false}));
}
