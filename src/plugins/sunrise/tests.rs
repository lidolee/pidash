use super::*;
use crate::test_support::{request, TestApp};
use axum::http::{Method, StatusCode};
use serde_json::{json, Value};

const T: i64 = 1_800_000_000_000;
const ZDF: &str = "/de/home/linearplayer/SV09007/ZDF%20HD";
const RTL: &str = "/de/home/linearplayer/SV09068/RTL%20HD";
const REPLAY: &str = "/de/home/replay/SV09007/crid:~~2F~~2Fgn.tv,imi:77fb/Title/null";

fn change(path: &str, pos: Option<f64>) -> Change {
    Change {
        path: path.into(),
        paused: false,
        pos,
        at: Some(T),
        settle: None,
    }
}

fn opened() -> Sunrise {
    let s = Sunrise::default();
    assert!(s.set(Some(1)));
    s
}

fn shared(s: &Sunrise) -> Shared {
    s.view(None, T).shared
}

#[test]
fn whoever_switches_sets_the_state_for_everyone() {
    let s = opened();
    s.change(change(ZDF, None), T).unwrap();
    let first = shared(&s);
    assert_eq!((first.path.as_deref(), first.pos), (Some(ZDF), None));
    // The first playing wall display determines the position, the second one follows it.
    for pos in [100.0, 200.0] {
        let c = Change {
            settle: Some(first.rev),
            ..change(ZDF, Some(pos))
        };
        s.change(c, T).unwrap();
    }
    let now = shared(&s);
    assert_eq!((now.rev, now.pos), (first.rev, Some(100.0)));
    // Seeking is a new command.
    s.change(change(REPLAY, Some(381.0)), T).unwrap();
    assert_eq!(shared(&s).rev, first.rev + 1);
    // A late first position belongs to the old state.
    let late = Change {
        settle: Some(first.rev),
        ..change(ZDF, Some(5.0))
    };
    s.change(late, T).unwrap();
    assert_eq!(shared(&s).pos, Some(381.0));
}

#[test]
fn implausible_time_is_replaced_by_our_own() {
    let s = opened();
    s.change(
        Change {
            at: Some(T - 400),
            ..change(ZDF, Some(1.0))
        },
        T,
    )
    .unwrap();
    assert_eq!(shared(&s).at, T - 400);
    s.change(
        Change {
            at: Some(T - 60_000),
            ..change(ZDF, Some(1.0))
        },
        T,
    )
    .unwrap();
    assert_eq!(shared(&s).at, T);
}

#[test]
fn only_player_pages_and_real_positions() {
    let s = opened();
    for bad in [
        "https://evil.example/linearplayer/1",
        "//evil.example/linearplayer/1",
        "/\\evil.example/linearplayer/1",
        "/de/home",
        "/de/home/linearplayer/1?x=1",
        "",
    ] {
        assert!(s.change(change(bad, None), T).is_err(), "{bad}");
    }
    assert!(s.change(change(ZDF, Some(f64::NAN)), T).is_err());
    assert!(s.change(change(ZDF, Some(-1.0)), T).is_err());
    assert_eq!(shared(&s).path, None);
}

#[test]
fn closed_accepts_nothing_and_remembers_only_the_channel() {
    let s = opened();
    s.change(change(RTL, Some(9.0)), T).unwrap();
    assert!(s.set(None));
    assert!(!s.set(None), "already closed");
    assert!(s.change(change(ZDF, None), T).is_err());
    s.set(Some(2));
    let again = shared(&s);
    assert_eq!((again.path.as_deref(), again.pos), (Some(RTL), None));
    s.change(change(REPLAY, Some(1.0)), T).unwrap();
    s.set(None);
    assert_eq!(shared(&s).path, None, "a programme is not remembered");
}

#[test]
fn counts_wall_displays_playing_along() {
    let s = opened();
    assert_eq!(s.view(Some("a"), T).screens, 1);
    assert_eq!(s.view(Some("a"), T).screens, 1);
    assert_eq!(s.view(Some("b"), T).screens, 2);
    assert_eq!(s.view(Some(&"x".repeat(65)), T).screens, 2);
    for i in 0..40 {
        s.view(Some(&format!("n{i}")), T);
    }
    assert_eq!(s.view(None, T).screens, MAX_SCREENS);
    s.set(None);
    assert_eq!(s.view(Some("a"), T).screens, 0, "closed counts nobody");
}

async fn post(app: &TestApp, path: &str, body: Option<Value>) -> StatusCode {
    request(&app.router, Method::POST, path, body).await.0
}

/// No prayer nearby, whenever the test runs.
fn no_prayers(app: &TestApp) {
    let mut s = app.state.settings.write();
    s.enable_fajr = false;
    s.enable_dhuhr = false;
    s.enable_asr = false;
    s.enable_maghrib = false;
    s.enable_isha = false;
    s.enable_salawat = false;
    s.enable_friday_morning = false;
    s.enable_friday_after_dhuhr = false;
}

#[tokio::test]
async fn open_sync_and_close_through_the_api() {
    let app = TestApp::new();
    no_prayers(&app);
    let mut events = app.state.infra.live.subscribe();
    let body = json!({"path": ZDF, "pos": 5.5});
    assert_eq!(
        post(&app, "/api/v1/sunrise/state", Some(body.clone())).await,
        StatusCode::CONFLICT
    );
    assert_eq!(
        post(&app, "/api/v1/sunrise/open", None).await,
        StatusCode::NO_CONTENT
    );
    assert!(matches!(events.try_recv(), Ok(LiveEvent::Plugin("sunrise", id)) if id != "null"));
    assert_eq!(
        post(&app, "/api/v1/sunrise/state", Some(body)).await,
        StatusCode::NO_CONTENT
    );
    let (_, v) = request(&app.router, Method::GET, "/api/v1/sunrise?screen=a", None).await;
    assert_eq!(
        (&v["path"], &v["pos"], &v["screens"]),
        (&json!(ZDF), &json!(5.5), &json!(1))
    );
    assert_eq!(
        post(&app, "/api/v1/sunrise/close", None).await,
        StatusCode::NO_CONTENT
    );
    assert!(matches!(events.try_recv(), Ok(LiveEvent::Plugin("sunrise", id)) if id == "null"));
}

#[tokio::test]
async fn call_to_prayer_closes_and_prevents_opening() {
    let app = TestApp::new();
    no_prayers(&app);
    open(&of(&app.state)).unwrap();
    step(&of(&app.state));
    assert!(of(&app.state).sunrise.opened().is_some());
    app.state.now_playing.write().event = Some("Fajr".into());
    step(&of(&app.state));
    assert_eq!(of(&app.state).sunrise.opened(), None);
    assert!(open(&of(&app.state)).is_err());
}

#[test]
fn closes_one_minute_before_the_call_to_prayer() {
    let app = TestApp::new();
    let settings = crate::config::Settings::default();
    let plugins = &app.state.plugins;
    let next = plugins
        .announcements(&settings, chrono::Utc::now())
        .last()
        .expect("prayer times")
        .epoch;
    let at = |secs| {
        let now = chrono::DateTime::from_timestamp(next + secs, 0).unwrap();
        announce::starts_within(plugins, &settings, now, MARGIN)
    };
    assert!(!at(-MARGIN - 1));
    assert!(at(-MARGIN));
    assert!(at(0));
}

#[tokio::test]
async fn other_playback_closes_only_after_the_grace_period() {
    let app = TestApp::new();
    no_prayers(&app);
    open(&of(&app.state)).unwrap();
    {
        let mut np = app.state.now_playing.write();
        np.source = "radio:srf1".into();
        np.paused = false;
    }
    step(&of(&app.state));
    assert!(of(&app.state).sunrise.opened().is_some(), "grace period");
    of(&app.state).sunrise.inner.lock().since = Instant::now().checked_sub(SETTLE);
    step(&of(&app.state));
    assert_eq!(of(&app.state).sunrise.opened(), None);
}

/// Call to prayer on or off; `quiet`: seconds of silence since then.
fn pray(app: &TestApp, on: bool, quiet: u64) {
    app.state.now_playing.write().event = on.then(|| "Asr".to_string());
    step(&of(&app.state));
    if let Some(r) = &mut of(&app.state).sunrise.inner.lock().resume {
        if r.quiet.is_some() {
            r.quiet = Instant::now().checked_sub(Duration::from_secs(quiet));
        }
    }
    step(&of(&app.state));
}

fn watching(path: &str, pos: f64) -> TestApp {
    let app = TestApp::new();
    no_prayers(&app);
    {
        let mut np = app.state.now_playing.write();
        np.source = "sufi-lounge".into();
        np.paused = true;
    }
    open(&of(&app.state)).unwrap();
    let s = &of(&app.state).sunrise;
    s.change(change(path, Some(pos)), now_ms()).unwrap();
    app
}

#[tokio::test]
async fn resumes_after_the_call_to_prayer() {
    for (path, pos) in [(REPLAY, Some(900.0)), (ZDF, None)] {
        let app = watching(path, 900.0);
        let s = &of(&app.state).sunrise;
        pray(&app, true, 0);
        assert_eq!(s.opened(), None);
        pray(&app, false, 6);
        assert_eq!(s.opened(), None, "gap before salawat");
        pray(&app, true, 0);
        pray(&app, false, 13);
        assert!(s.opened().is_some());
        let now = shared(s);
        assert_eq!((now.path.as_deref(), now.paused), (Some(path), false));
        assert_eq!(
            now.pos.map(f64::round),
            pos,
            "recording: same position, otherwise live"
        );
    }
}

#[tokio::test]
async fn stays_closed_after_the_call_to_prayer_when_no_longer_wanted() {
    // Paused, closed by hand, something else started, too long ago.
    for case in 0..4 {
        let app = watching(ZDF, 900.0);
        let s = &of(&app.state).sunrise;
        if case == 0 {
            s.inner.lock().shared.paused = true;
        }
        pray(&app, true, 0);
        match case {
            1 => close(&of(&app.state)),
            2 => app.state.now_playing.write().paused = false,
            3 => {
                let long_ago = Instant::now().checked_sub(RESUME_MAX * 2);
                s.inner.lock().resume.as_mut().unwrap().since = long_ago.unwrap();
            }
            _ => {}
        }
        pray(&app, false, 13);
        app.state.now_playing.write().paused = true;
        pray(&app, false, 13);
        assert_eq!(s.opened(), None, "case {case}");
    }
}

/// Update or crash: same id and position, so no window notices anything.
#[test]
fn service_restart_does_not_end_playback() {
    let db = crate::db::open_in_memory();
    let s = opened();
    s.change(change(REPLAY, Some(381.0)), T).unwrap();
    s.save(&db, "a");
    let again = Sunrise::default();
    again.load(&db, "a");
    assert_eq!(again.opened(), Some(1));
    assert_eq!(shared(&again), shared(&s));
    // The device itself restarted: closed, and a recording does not come back unasked.
    let fresh = Sunrise::default();
    fresh.load(&db, "b");
    assert_eq!((fresh.opened(), shared(&fresh).path), (None, None));
}

/// Up to 0.17.0 Sunrise TV had a volume of its own, and it was stored.
#[test]
fn a_stored_volume_of_an_older_version_no_longer_counts() {
    let db = crate::db::open_in_memory();
    opened().save(&db, "a");
    let mut old: serde_json::Value =
        serde_json::from_str(&crate::db::kv_get(&db, KV).unwrap()).unwrap();
    old["volume"] = 40.into();
    crate::db::kv_set(&db, KV, &old.to_string());
    let s = Sunrise::default();
    s.load(&db, "a");
    assert_eq!(s.opened(), Some(1), "the rest is read");
    assert_eq!(s.view(None, T).volume, 100);
}

#[test]
fn restart_during_the_call_to_prayer_resumes_afterwards() {
    let db = crate::db::open_in_memory();
    let s = opened();
    s.change(change(ZDF, Some(5.0)), T).unwrap();
    let later = s.interrupted(T);
    s.set(None);
    s.inner.lock().resume = later;
    s.save(&db, "a");
    let again = Sunrise::default();
    again.load(&db, "a");
    assert!(again.opened().is_none());
    assert_eq!(again.inner.lock().resume.as_ref().unwrap().path, ZDF);
}

#[test]
fn versions_compare_like_in_chrome() {
    assert_eq!(outdated("1.1.0"), Some(true));
    assert_eq!(outdated("1.4"), Some(true));
    assert_eq!(outdated("1.10.0"), Some(false));
    let offer = OFFER.split("version='").last().unwrap();
    let offer = offer.split('\'').next().unwrap();
    assert_eq!(outdated(offer), Some(false), "{offer}");
    for bad in ["", "1.", "x", "1.2.3.4.5", "-1", "1.4.99999999999"] {
        assert_eq!(outdated(bad), None, "{bad}");
    }
}

#[test]
fn the_problem_names_the_screens_in_both_languages() {
    assert!(problem(&[]).is_none());
    let p = problem(&["Hall".into(), "Kitchen".into()]).unwrap();
    assert_eq!(
        p.text,
        "Sunrise TV on Hall, Kitchen: the browser extension is out of date."
    );
    let found = crate::i18n::find(&p.text).unwrap();
    assert_eq!(found["values"], json!({"screens": "Hall, Kitchen"}));
}

/// `(Content-Security-Policy, X-Frame-Options)` of the answer to a GET.
async fn frame_headers(app: &TestApp, path: &str) -> (Option<String>, Option<String>) {
    use crate::test_support::{build_request, send};
    let r = send(&app.router, build_request(Method::GET, path, None)).await;
    assert_eq!(r.status, StatusCode::OK, "{path}");
    let get = |name: &str| r.headers.get(name).map(|v| v.to_str().unwrap().to_string());
    (get("content-security-policy"), get("x-frame-options"))
}

#[tokio::test]
async fn only_the_wall_around_the_player_may_be_framed_and_only_there() {
    let app = TestApp::new();
    let framed = (
        Some("frame-ancestors https://www.sunrisetv.ch".into()),
        None,
    );
    assert_eq!(frame_headers(&app, "/?sunrise=1").await, framed);
    let denied = (None, Some("DENY".into()));
    for path in ["/", "/?sunrise=1&x=1", "/?sunrise=2", "/listen?sunrise=1"] {
        assert_eq!(frame_headers(&app, path).await, denied, "{path}");
    }
}

#[tokio::test]
async fn nothing_may_be_framed_while_the_plugin_is_off() {
    let db = db::open_in_memory();
    db::kv_set(&db, "plugins", r#"{"sunrise":false}"#);
    let app = TestApp::with_db(db);
    let denied = (None, Some("DENY".into()));
    assert_eq!(frame_headers(&app, "/?sunrise=1").await, denied);
}
