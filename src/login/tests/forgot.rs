//! A forgotten password: the code on the device's own screen, and what it does and does not change.

use super::*;

const NEW: &str = "four quiet spoons";

async fn code_on_screen(app: &TestApp) -> Value {
    let r = send(&app.router, on_own_screen(Method::GET, FORGOT)).await;
    assert_eq!(
        (r.status.as_u16(), &r.headers[header::CACHE_CONTROL]),
        (200, &HeaderValue::from_static("no-store"))
    );
    r.body["code"].clone()
}

fn reset(code: &Value, password: &str) -> Value {
    json!({"code": code, "password": password})
}

#[tokio::test]
async fn new_password_with_the_code_from_the_screen() {
    let (app, _fake) = new_app().await;
    let (b, old, wall) = (Browser::new(&app), Browser::new(&app), Browser::new(&app));
    old.sign_in().await;
    let code = wall.post(SCREEN, json!({})).await.body["code"].clone();
    let r = old
        .post(SCREENS, json!({"code": code, "name": "Hall"}))
        .await;
    assert_eq!(
        (r.status.as_u16(), wall.screen_state().await.as_str()),
        (204, "ok")
    );

    // Without the screen there is no way, and the answer says what to do.
    let r = b.post(FORGOT, json!({})).await;
    assert_eq!(
        (r.status.as_u16(), &r.body["error"]["code"]),
        (409, &json!("forgot_no_screen"))
    );
    assert_eq!(code_on_screen(&app).await, Value::Null, "nobody asked");
    assert_eq!(b.post(FORGOT, json!({})).await.status, 204);
    let code = code_on_screen(&app).await;
    assert_eq!(code.as_str().unwrap().len(), 8);
    assert_eq!(
        old.post(STOP, json!({})).await.status,
        200,
        "asking changes nothing"
    );

    assert_eq!(b.post(RESET, reset(&json!("1"), NEW)).await.status, 403);
    assert_eq!(b.post(RESET, reset(&code, "short")).await.status, 400);
    assert_eq!(b.post(RESET, reset(&code, NEW)).await.status, 204);
    assert_eq!(b.get(LOGIN).await.body["username"], USER);
    assert_eq!(code_on_screen(&app).await, Value::Null, "used up");
    assert_eq!(b.post(RESET, reset(&code, PASSWORD)).await.status, 403);

    // The old password and its sessions are over; the screen stays.
    assert_eq!(old.post(STOP, json!({})).await.status, 401);
    assert_eq!(old.sign_in().await.status, 403);
    assert_eq!(wall.get("/api/today").await.status, 200);
    let r = old
        .post(LOGIN, json!({"username": USER, "password": NEW}))
        .await;
    assert_eq!(r.status, 204);
    let events = b.get("/api/v1/events").await.body.to_string();
    for action in [
        "password code shown",
        "password not reset",
        "password reset",
    ] {
        assert!(events.contains(&format!("\"{action}\"")), "{action}");
    }
    assert!(!events.contains(code.as_str().unwrap()));
}

/// Only a page in the browser on the device itself sees the code.
#[tokio::test]
async fn the_code_is_only_on_the_devices_own_screen() {
    let (app, _fake) = new_app().await;
    code_on_screen(&app).await;
    let b = Browser::new(&app);
    assert_eq!(b.post(FORGOT, json!({})).await.status, 204);
    for req in not_on_own_screen(Method::GET, FORGOT) {
        let r = send(&app.router, req).await;
        assert!([401, 403, 404].contains(&r.status.as_u16()));
        assert!(r.body["code"].is_null());
    }
    // The guard lets the owner pass, the handler does not.
    b.sign_in().await;
    assert_eq!(b.get(FORGOT).await.status, 404);
    // Another website cannot make the code appear or use it.
    for path in [FORGOT, RESET] {
        let mut req = b.request(Method::POST, path, Some(json!({})));
        let evil = HeaderValue::from_static("http://evil.example");
        req.headers_mut().insert(header::ORIGIN, evil);
        assert_eq!(send(&app.router, req).await.status, 403);
    }
}

/// A question from elsewhere does not pass for the screen.
#[tokio::test]
async fn another_device_does_not_count_as_the_screen() {
    let (app, _fake) = new_app().await;
    for req in not_on_own_screen(Method::GET, FORGOT) {
        send(&app.router, req).await;
    }
    let r = Browser::new(&app).post(FORGOT, json!({})).await;
    assert_eq!(r.status, 409);
}

#[test]
fn keys_stay_and_the_account_of_0_10_1_gets_a_new_password_too() {
    let g = gate_on(db::open_in_memory(), RequestPolicy::default());
    let old = super::super::account::OldAccount::for_tests(USER, PASSWORD);
    g.edit(|s| {
        s.account = Some(old);
        Ok(())
    })
    .unwrap();
    let key = add_key(&g);
    g.forgot_code();
    g.forgot(ip(7)).unwrap();
    let code = g.forgot_code().unwrap();
    g.reset_password(ip(7), &code, NEW, "A").unwrap();
    assert!(g.find(&hash(&key)).is_some_and(|k| !k.undecided));
    assert!(g.sign_in(ip(7), WHO, None, "A").is_err());
    assert!(g.sign_in(ip(7), (USER, NEW), None, "A").is_ok());
}

#[test]
fn codes_cannot_be_guessed_and_failed_sign_ins_do_not_get_in_the_way() {
    let g = gate(RequestPolicy::default());
    g.forgot_code();
    // Whoever forgot the password has usually tried a few before.
    for _ in 0..=tries::PER_IP {
        assert!(g.sign_in(ip(7), (USER, "wrong"), None, "A").is_err());
    }
    g.forgot(ip(7)).unwrap();
    let code = g.forgot_code().unwrap();
    let wrong = |from| g.reset_password(ip(from), "x", NEW, "A");
    for _ in 0..tries::PER_IP {
        assert!(matches!(wrong(8), Err(Denied::Wrong)));
    }
    assert!(matches!(wrong(8), Err(Denied::Later)));
    let r = g.reset_password(ip(8), &code, NEW, "A");
    assert!(
        matches!(r, Err(Denied::Later)),
        "locked out, even with the code"
    );
    g.reset_password(ip(7), &code, NEW, "A").unwrap();
    assert!(g.sign_in(ip(7), (USER, NEW), None, "A").is_ok());

    // Many addresses: the code goes, and the next one takes its time.
    g.forgot(ip(7)).unwrap();
    for from in 20..30 {
        wrong(from).unwrap_err();
    }
    assert_eq!(g.forgot_code(), None);
    // The owner need not have tried anything: a sentence of its own, not "Wait 15 minutes".
    let Err(Denied::Error(e)) = g.forgot(ip(7)) else {
        panic!("a new code at once");
    };
    assert_eq!(e.status(), 429);
    assert!(
        matches!(e, AppError::Coded { code, .. } if code == "forgot_later"),
        "translated"
    );
}

#[test]
fn without_an_account_there_is_nothing_to_forget() {
    let db = db::open_in_memory();
    let none = gate_on(db, RequestPolicy::default());
    let locked = db::open_in_memory();
    write(&locked.lock(), &Stored::locked()).unwrap();
    for g in [none, gate_on(locked, RequestPolicy::default())] {
        g.forgot_code();
        assert!(matches!(g.forgot(ip(7)), Err(Denied::Error(_))));
        let r = g.reset_password(ip(7), "", NEW, "A");
        assert!(matches!(r, Err(Denied::Error(_))));
    }
}

/// Two at once with the same code: one wins.
#[test]
fn a_code_sets_only_one_password() {
    let g = gate(RequestPolicy::default());
    g.forgot_code();
    g.forgot(ip(7)).unwrap();
    let code = g.forgot_code().unwrap();
    let ok: usize = std::thread::scope(|s| {
        let one = |n: u8| {
            let (g, code) = (&g, &code);
            s.spawn(move || g.reset_password(ip(n), code, NEW, "A").is_ok())
        };
        let all: Vec<_> = (1..9).map(one).collect();
        all.into_iter()
            .map(|t| usize::from(t.join().unwrap()))
            .sum()
    });
    assert_eq!((ok, g.clients().len()), (1, 1));
}
