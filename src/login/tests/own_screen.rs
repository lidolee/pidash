//! The device's own screen after the first account, and pairing another one during the first setup.

use super::*;
use crate::login::credentials::FRESH;

async fn screen_asks(app: &TestApp, req: Request<Body>) -> (TestResponse, String) {
    let r = send(&app.router, req).await;
    let cookie = r.headers.get(header::SET_COOKIE);
    let cookie = cookie.map(|c| c.to_str().unwrap().split(';').next().unwrap().to_string());
    (r, cookie.unwrap_or_default())
}

/// Does the browser with the code's `cookie`, on the device itself, count as paired?
async fn state_of(app: &TestApp, cookie: &str) -> Value {
    let mut req = on_own_screen(Method::GET, SCREEN);
    let cookie = cookie.parse().unwrap();
    req.headers_mut().insert(header::COOKIE, cookie);
    send(&app.router, req).await.body["state"].clone()
}

/// A new device with an account that the browser just created.
async fn first_account(b: &Browser<'_>) {
    crate::db::kv_set(&b.app.state.db, "first_start", "place");
    let code = code_on_device(b.app).await.body["code"].clone();
    let r = b.post(SETUP, setup(code.as_str().unwrap())).await;
    assert_eq!(r.status, 204, "{}", r.body);
}

fn new_device() -> TestApp {
    app_with(fake::google(), |c| new_database(c).unwrap())
}

#[tokio::test]
async fn own_screen_needs_no_code_after_the_first_account_but_only_once() {
    let app = new_device();
    let b = Browser::new(&app);
    let ask = || on_own_screen(Method::POST, SCREEN);
    assert_eq!(screen_asks(&app, ask()).await.0.status, 409, "too early");
    first_account(&b).await;

    // Nobody else gains anything, however the request is dressed up.
    for req in not_on_own_screen(Method::POST, SCREEN) {
        screen_asks(&app, req).await;
        let list = b.get(CLIENTS).await.body;
        assert_eq!(list["clients"].as_array().unwrap().len(), 1);
    }

    let (r, cookie) = screen_asks(&app, ask()).await;
    assert_eq!(r.status, 200);
    assert_eq!(state_of(&app, &cookie).await, "ok");
    let list = b.get(CLIENTS).await.body;
    let own = &list["clients"][1];
    assert_eq!(
        (&own["kind"], &own["name"]),
        (&json!("screen"), &json!("Screen on the device"))
    );

    // The owner removes it: it does not come back by itself.
    let path = format!("{CLIENTS}/{}", own["id"]);
    assert_eq!(b.go(Method::DELETE, &path, json!({})).await.status, 204);
    let (_, cookie) = screen_asks(&app, ask()).await;
    assert_eq!(state_of(&app, &cookie).await, "waiting");
}

#[tokio::test]
async fn a_wrong_setup_code_does_not_make_the_screen_expected() {
    let (app, _fake) = new_app().await;
    let b = Browser::new(&app);
    assert_eq!(b.post(SETUP, setup("00000000")).await.status, 409);
    let (_, cookie) = screen_asks(&app, on_own_screen(Method::POST, SCREEN)).await;
    assert_eq!(state_of(&app, &cookie).await, "waiting");
}

#[test]
fn own_screen_is_named_in_the_language_of_the_wizard() {
    let g = gate_on(db::open_in_memory(), RequestPolicy::default());
    let code = g.setup_code().unwrap().unwrap();
    g.create(ip(7), &code, WHO, "A", "de").unwrap();
    let (code, _, _) = g.screen_begin(ip(8)).unwrap();
    g.pair_own_screen(&code);
    assert_eq!(g.clients()[1].name, "Bildschirm am Gerät");
}

/// A setup easily takes longer than a password counts as recent.
#[tokio::test]
async fn first_setup_pairs_a_screen_without_the_password_again() {
    let db = db::open_in_memory();
    crate::db::kv_set(&db, "first_start", "place");
    let g = gate_on(db.clone(), RequestPolicy::default());
    let code = g.setup_code().unwrap().unwrap();
    let founder = g.create(ip(7), &code, WHO, "A", "en").unwrap();
    let other = sign_in(&g);
    let app = probe(&g);
    let long_ago = Instant::now().checked_sub(FRESH).unwrap();
    g.signed_in.lock().values_mut().for_each(|t| *t = long_ago);
    let post = |secret: &str, path: &str| {
        let mut req = build_request(Method::POST, path, None);
        let cookie = format!("{COOKIE}={secret}").parse().unwrap();
        req.headers_mut().insert(header::COOKIE, cookie);
        status(&app, wire(req))
    };
    assert_eq!(post(&founder, SCREENS).await, 200);
    assert_eq!(post(&founder, "/api/v1/backup/restore").await, 403);
    assert_eq!(post(&other, SCREENS).await, 403, "another browser");

    crate::start::go_to(&db, crate::start::Step::Screens, true);
    assert_eq!(post(&founder, SCREENS).await, 403, "closed");
    crate::start::go_to(&db, crate::start::Step::Screens, false);
    assert_eq!(post(&founder, SCREENS).await, 200);
    crate::start::go_to(&db, crate::start::Step::Done, false);
    assert_eq!(post(&founder, SCREENS).await, 403, "finished");
    crate::start::again(&db, false);
    assert_eq!(post(&founder, SCREENS).await, 403, "started again");
}
