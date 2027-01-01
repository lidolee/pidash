use super::*;
use crate::config::Settings;
use crate::db;
use crate::plugins::Plugins;
use crate::test_support::{request, write_script, TestApp};
use crate::tools::Tools;
use axum::http::{Method, StatusCode};
use serde_json::{json, Value};

const T: i64 = 1_800_000_000_000;
const VIDEO: &str = "M7lc1UVf-VE";

fn playing(pos: f64, duration: Option<f64>) -> Watch {
    let w = Watch::default();
    assert!(w.set(Some(1)));
    w.command(Shared {
        id: Some(VIDEO.into()),
        pos,
        at: T,
        duration,
        ..Shared::default()
    });
    w
}

fn shared(w: &Watch) -> Shared {
    w.view(None, T).shared
}

#[test]
fn the_position_advances_with_time_and_stands_still_while_paused() {
    let w = playing(10.0, None);
    assert_eq!(shared(&w).pos_at(T + 5_000), 15.0);
    // Before the start every display waits at the first position.
    assert_eq!(shared(&w).pos_at(T - 2_000), 10.0);
    w.control(Control::Pause, T + 5_000).unwrap();
    let paused = shared(&w);
    assert_eq!((paused.paused, paused.pos_at(T + 60_000)), (true, 15.0));
    w.control(Control::Resume, T + 60_000).unwrap();
    assert_eq!(shared(&w).pos_at(T + 61_000), 16.0);
}

#[test]
fn every_command_is_a_new_state_and_seeking_keeps_the_pause() {
    let w = playing(0.0, None);
    let first = shared(&w).rev;
    w.control(Control::Pause, T).unwrap();
    w.control(Control::Seek { pos: 90.0 }, T).unwrap();
    let now = shared(&w);
    assert_eq!((now.rev, now.paused, now.pos), (first + 2, true, 90.0));
    for pos in [-1.0, f64::NAN, MAX_SECONDS + 1.0] {
        assert!(w.control(Control::Seek { pos }, T).is_err(), "{pos}");
    }
    assert_eq!(shared(&w).rev, first + 2);
}

#[test]
fn nothing_is_controlled_while_closed() {
    let w = Watch::default();
    assert!(w.control(Control::Pause, T).is_err());
    assert!(w.set(Some(1)));
    assert!(w.control(Control::Pause, T).is_err(), "open but no video");
}

#[test]
fn a_report_counts_only_for_the_current_state() {
    let w = playing(0.0, None);
    let rev = shared(&w).rev;
    let report = |rev, ended, error| Report { rev, ended, error };
    assert!(!w.report(report(rev - 1, true, Some(150))), "outdated");
    assert_eq!(shared(&w).error, None);
    assert!(!w.report(report(rev, false, Some(150))));
    assert_eq!(shared(&w).error, Some(150));
    // A new command clears the error.
    w.control(Control::Seek { pos: 3.0 }, T).unwrap();
    assert_eq!(shared(&w).error, None);
    assert!(w.report(report(rev + 1, true, None)));
    assert!(w.set(None));
    assert!(!w.report(report(rev + 2, true, None)), "closed");
}

#[test]
fn a_video_of_known_length_is_over_a_little_after_its_end() {
    let w = playing(0.0, Some(60.0));
    assert!(!shared(&w).over(T + 65_000));
    assert!(shared(&w).over(T + 71_000));
    assert!(!shared(&playing(0.0, None)).over(T + 86_400_000));
}

#[test]
fn only_what_plays_resumes_after_an_announcement() {
    let w = playing(10.0, None);
    let r = w.interrupted(T + 4_000).unwrap();
    assert_eq!((r.shared.pos, r.shared.id.as_deref()), (14.0, Some(VIDEO)));
    w.control(Control::Pause, T).unwrap();
    assert!(w.interrupted(T).is_none(), "paused");
    assert!(Watch::default().interrupted(T).is_none(), "closed");
}

#[test]
fn wall_displays_are_counted_while_they_ask() {
    let w = playing(0.0, None);
    assert_eq!(w.view(Some("a"), T).screens, 1);
    assert_eq!(w.view(Some("b"), T).screens, 2);
    assert_eq!(w.view(Some("a"), T).screens, 2);
    assert_eq!(w.view(Some(&"x".repeat(MAX_ID + 1)), T).screens, 2);
    assert!(w.set(None));
    assert_eq!(
        w.view(Some("a"), T).screens,
        0,
        "closed: nobody plays along"
    );
}

/// An app whose only plugin is YouTube; no announcement is near, whenever the test runs.
pub(in crate::plugins::youtube) fn app(dir: &std::path::Path) -> TestApp {
    let ytdlp = dir.join("yt-dlp");
    write_script(&ytdlp, "#!/bin/sh\nexit 1\n");
    let tools = Tools::for_test(ytdlp, dir.to_path_buf());
    let db = db::open_in_memory();
    let youtube = super::super::Youtube::for_test(tools.clone(), dir.join("media"));
    let plugins = Plugins::new(vec![Arc::new(youtube)], &db, &tools);
    let app = TestApp::with_plugins(db, plugins);
    *app.state.settings.write() = Settings {
        enable_fajr: false,
        enable_dhuhr: false,
        enable_asr: false,
        enable_maghrib: false,
        enable_isha: false,
        enable_friday_morning: false,
        ..Settings::default()
    };
    app
}

async fn view(app: &TestApp) -> Value {
    let (status, body) = request(&app.router, Method::GET, "/api/v1/youtube/watch", None).await;
    assert_eq!(status, StatusCode::OK);
    body
}

async fn post(app: &TestApp, path: &str, body: Value) -> StatusCode {
    let path = format!("/api/v1/youtube/watch/{path}");
    request(&app.router, Method::POST, &path, Some(body))
        .await
        .0
}

#[tokio::test]
async fn a_video_opens_on_the_displays_is_controlled_and_closes_at_its_end() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    let mut events = app.state.infra.live.subscribe();
    assert_eq!(view(&app).await["open"], Value::Null);
    assert_eq!(post(&app, "control", json!({"action": "pause"})).await, 409);
    assert_eq!(post(&app, "play", json!({"id": "not a video"})).await, 400);

    let play = json!({"id": VIDEO, "title": "Title", "duration": 61.0});
    assert_eq!(post(&app, "play", play).await, 204);
    let v = view(&app).await;
    assert!(v["open"].is_i64());
    assert_eq!(
        (&v["id"], &v["title"], &v["paused"]),
        (&json!(VIDEO), &json!("Title"), &json!(false))
    );
    assert_eq!(
        (&v["pos"], &v["duration"], &v["error"]),
        (&json!(0.0), &json!(61.0), &Value::Null)
    );
    // It starts a little later, so that every display has loaded it.
    assert!(v["at"].as_i64().unwrap() > v["now"].as_i64().unwrap());
    assert!(app.state.plugins.showing(&app.state));
    let opened = events.try_recv().unwrap();
    assert!(matches!(opened, LiveEvent::Plugin("youtube", id) if id != "null"));

    assert_eq!(
        post(&app, "control", json!({"action": "seek", "pos": 30})).await,
        204
    );
    assert_eq!(post(&app, "control", json!({"action": "pause"})).await, 204);
    let v = view(&app).await;
    // Between the two commands the video ran on for a moment.
    let pos = v["pos"].as_f64().unwrap();
    assert!(
        v["paused"] == json!(true) && (30.0..31.0).contains(&pos),
        "{v}"
    );

    // A display could not play it: everyone learns why.
    let rev = v["rev"].as_u64().unwrap();
    assert_eq!(
        post(&app, "report", json!({"rev": rev, "error": 150})).await,
        204
    );
    assert_eq!(view(&app).await["error"], 150);
    // The video ended on a display: closed for everyone.
    assert_eq!(
        post(&app, "report", json!({"rev": rev, "ended": true})).await,
        204
    );
    let v = view(&app).await;
    assert_eq!((&v["open"], &v["id"]), (&Value::Null, &Value::Null));
    assert!(!app.state.plugins.showing(&app.state));
    let closed = events.try_recv().unwrap();
    assert!(matches!(closed, LiveEvent::Plugin("youtube", id) if id == "null"));
}

#[tokio::test]
async fn stopping_the_plugin_closes_the_player_and_a_new_display_learns_the_state() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    let greeting = || app.state.plugins.greetings(&app.state);
    assert_eq!(greeting(), [("youtube", "null".to_string())]);
    assert_eq!(post(&app, "play", json!({"id": VIDEO})).await, 204);
    assert_ne!(greeting()[0].1, "null");
    app.state.plugins.stop(&app.state);
    assert_eq!(greeting(), [("youtube", "null".to_string())]);
    assert_eq!(
        post(&app, "close", json!({})).await,
        204,
        "closing twice is fine"
    );
}

#[tokio::test]
async fn it_closes_when_pidash_plays_again_itself() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    let ctx = app
        .state
        .plugins
        .find::<super::super::Youtube>()
        .watch
        .with(&app.state);
    assert_eq!(post(&app, "play", json!({"id": VIDEO})).await, 204);
    {
        let mut np = app.state.now_playing.write();
        np.paused = false;
        np.source = "local".into();
    }
    step(&ctx);
    assert!(
        ctx.watch.opened().is_some(),
        "the engine reports its pause with a delay"
    );
    ctx.watch.inner.lock().since = Some(Instant::now() - SETTLE);
    step(&ctx);
    assert_eq!(ctx.watch.opened(), None);
}
