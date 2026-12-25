//! Connecting a Google calendar: the way there and back, and the attacks on it.

use super::*;

/// The return from Google leads to the setup assistant if that is at the calendar step.
#[tokio::test]
async fn google_returns_to_the_setup_assistant() {
    use crate::start::{self, Step};
    let (app, fake) = new_app().await;
    let b = Browser::new(&app);
    b.sign_in().await;
    start::again(&app.state.db, false);
    start::go_to(&app.state.db, Step::Calendar, false);
    assert_eq!(b.connect(&fake).await, "/start?calendar=connected");
    start::go_to(&app.state.db, Step::Calendar, true);
    let back = format!("{CALLBACK}?state=x&error=access_denied");
    assert_eq!(b.outcome(&back).await, "expired", "closed: to the settings");
}

/// The calendar grants no access, and the way back only leads to this device, whatever the `Host` says.
#[tokio::test]
async fn calendar_flow_starts_only_signed_in_and_on_this_device() {
    let (app, _fake) = new_app().await;
    let b = Browser::new(&app);
    assert_eq!(location(&b.get(CONNECT_CALENDAR).await), "/login");
    b.sign_in().await;
    // The guard lets a foreign IP through (port forwarding).
    let mut req = b.request(Method::GET, CONNECT_CALENDAR, None);
    let other = HeaderValue::from_static("10.0.0.66");
    req.headers_mut().insert(header::HOST, other);
    let r = send(&app.router, req).await;
    assert_eq!(location(&r), "/settings/calendars?calendar=setup");
}

#[tokio::test]
async fn flow_works_once_and_only_in_the_same_browser() {
    let (app, fake) = new_app().await;
    let b = Browser::new(&app);
    b.sign_in().await;
    let back = b.at_google(&fake).await;
    // Someone plants their return link in another browser.
    let other = Browser::new(&app);
    assert_eq!(other.outcome(&back).await, "expired");
    let wrong = back.replacen("state=", "state=0", 1);
    assert_eq!(b.outcome(&wrong).await, "expired");
    // Tampered cookie.
    let flow = |b: &Browser| {
        let jar = b.jar.lock();
        jar.iter()
            .find(|(k, _)| k == "pidash_flow")
            .unwrap()
            .clone()
    };
    let (name, value) = flow(&b);
    *other.jar.lock() = vec![(name, value.replace(LAN_HOST, "evil.example"))];
    assert_eq!(other.outcome(&back).await, "expired");
    // A wrong issuer uses up the flow without Google being asked.
    let evil = back.replace("accounts.google.com", "evil.example");
    assert_eq!(b.outcome(&evil).await, "google");
    assert!(fake.script.lock().asked.is_empty());
    let back = b.at_google(&fake).await;
    let used = flow(&b);
    assert_eq!(b.outcome(&back).await, "connected");
    b.jar.lock().push(used);
    assert_eq!(b.outcome(&back).await, "expired", "second time");
    // "Cancel" at Google.
    let back = b.at_google(&fake).await;
    let back = back.replace("code=c", "error=access_denied");
    assert_eq!(b.outcome(&back).await, "google");
}

/// Connecting needs both permissions and a browser that is still signed in.
#[tokio::test]
async fn calendar_needs_a_session_and_both_permissions() {
    let (app, fake) = new_app().await;
    let b = Browser::new(&app);
    b.sign_in().await;
    let list = || async { b.get(CONNECTIONS).await.body };
    assert_eq!(list().await["google"], true);
    let scope = std::mem::take(&mut fake.script.lock().scope);
    assert_eq!(b.connect(&fake).await, "denied");
    fake.script.lock().scope = scope;
    assert_eq!(list().await["connections"], json!([]));
    // Signed out in the meantime.
    let back = b.at_google(&fake).await;
    let asked = fake.script.lock().asked.len();
    b.post("/api/v1/login/logout", json!({})).await;
    assert_eq!(b.outcome(&back).await, "not_allowed");
    assert_eq!(fake.script.lock().asked.len(), asked);
    assert!(b.session().is_none(), "Google signs nobody in");
    b.sign_in().await;
    assert_eq!(b.connect(&fake).await, "connected");
    let one = list().await["connections"][0].clone();
    assert_eq!(
        (&one["provider"], &one["kind"]),
        (&json!("google"), &json!("account"))
    );
    let path = format!("{CONNECTIONS}/{}", one["id"].as_str().unwrap());
    let gone = b.go(Method::DELETE, &path, json!({})).await;
    assert_eq!(gone.body["revoked"], true);
    assert_eq!(list().await["connections"], json!([]));
}

/// The attack: someone only swaps the target address in the `state` and plants the link on the owner.
/// The code ends up with the attacker, who tries to redeem it here with their own flow (and a stolen
/// session).
#[tokio::test]
async fn attack_swapped_target_address_gains_nothing() {
    let (app, fake) = new_app().await;
    let evil = Browser::new(&app);
    evil.from.set(66);
    evil.sign_in().await;
    let given = evil.at_relay().await;
    let state = given["state"].clone();
    assert!(state.ends_with(&format!("~{LAN_HOST}")));
    let swapped = state.replace(LAN_HOST, "10.0.0.66");
    // The owner clicks all the way through, even past the wrong address being shown.
    let back = at_google(&fake, &given, &swapped);
    // The way it arrived at the attacker: the `state` is not ours.
    assert_eq!(evil.outcome(&back).await, "expired");
    assert!(fake.script.lock().asked.is_empty());
    // With the original `state`: Google rejects the code because the verifier was computed for the
    // other address.
    let back = back.replace(&swapped, &state);
    assert_eq!(evil.outcome(&back).await, "google");
    assert_eq!(fake.script.lock().asked.len(), 1);
    // Cross-check: with the real address the same way works.
    assert_eq!(evil.connect(&fake).await, "connected");
}

/// Login CSRF: someone consents with THEIR OWN Google account and plants the return link on the owner,
/// so that the owner's device shows the attacker's calendar.
#[tokio::test]
async fn attack_foreign_google_account_cannot_be_planted() {
    let (app, fake) = new_app().await;
    let owner = Browser::new(&app);
    owner.sign_in().await;
    let list = || async { owner.get(CONNECTIONS).await.body["connections"].clone() };
    // The attacker's flow, even begun on this device; the code is real.
    let evil = Browser::new(&app);
    evil.from.set(66);
    evil.sign_in().await;
    let back = evil.at_google(&fake).await;
    assert_eq!(
        owner.outcome(&back).await,
        "expired",
        "without a flow of their own"
    );
    // Not even while the owner is connecting at that moment.
    let mine = owner.at_relay().await;
    let _ = at_google(&fake, &mine, &mine["state"]);
    assert_eq!(owner.outcome(&back).await, "expired");
    // The attacker's flow cookie is only valid from the attacker's address.
    let theirs = evil.jar.lock().clone();
    let flow = theirs.into_iter().find(|(k, _)| k == "pidash_flow");
    let own = owner.jar.lock().clone();
    owner.jar.lock().retain(|(k, _)| k != "pidash_flow");
    owner.jar.lock().extend(flow);
    assert_eq!(owner.outcome(&back).await, "expired");
    *owner.jar.lock() = own;
    assert!(fake.script.lock().asked.is_empty(), "no code was redeemed");
    // The attacker knows the owner's `state` (http can be sniffed) and only inserts their own code.
    // It belongs to the attacker's verifier and `nonce`.
    let theirs = evil.at_relay().await;
    let _ = at_google(&fake, &theirs, &theirs["state"]);
    let mixed = format!("{CALLBACK}?state={}&code=c", mine["state"]);
    assert_eq!(owner.outcome(&mixed).await, "google");
    assert_eq!(list().await, json!([]));
    // Even without PKCE it fails because of the `nonce`.
    let mine = owner.at_relay().await;
    fake.script.lock().challenge = None;
    let mixed = format!("{CALLBACK}?state={}&code=c", mine["state"]);
    assert_eq!(owner.outcome(&mixed).await, "google");
    assert_eq!(list().await, json!([]));
    // Cross-check.
    assert_eq!(owner.connect(&fake).await, "connected");
    assert_eq!(list().await.as_array().unwrap().len(), 1);
}

/// Neither after `login-reset` nor with a new account, and not for a key either.
#[tokio::test]
async fn calendars_of_the_previous_account_are_gone() {
    let (state, _rx) = crate::test_support::test_state();
    let calendar = plugins::calendar_of(&state);
    let gate = Gate::of(&state);
    let new_account = || {
        let code = gate.setup_code().unwrap().unwrap();
        gate.create(ip(7), &code, WHO, "A", "en").unwrap();
    };
    let seen = || {
        let cal = calendar.calendar.now.read();
        let list = cal.upcoming(chrono::Utc::now(), chrono_tz::UTC);
        let shown = list.is_some_and(|l| !l.is_empty());
        drop(cal);
        let links = state.plugins.set_up("calendar", &state);
        [shown, links]
    };
    let connect = || {
        plugins::calendar_tests::connected(&calendar, "Dentist");
        assert_eq!(seen(), [true; 2]);
    };
    new_account();
    connect();
    gate.refresh();
    assert_eq!(seen(), [true; 2]);
    // What `login-reset` writes in another process; the service notices on the next request, before
    // it answers.
    let reset = r#"{"enabled":false,"last_id":1,"clients":[],"closed":true}"#;
    db::try_kv_set(&state.db, KV_KEY, reset).unwrap();
    *gate.loaded.lock() = Instant::now() - RELOAD_EVERY;
    gate.refresh();
    assert_eq!(seen(), [false; 2], "after login-reset");
    // The database was gone, but the files next to it were not.
    connect();
    new_account();
    assert_eq!(seen(), [false; 2], "new account");
}
