use super::*;
use crate::plugins::sunrise::{close, of};
use crate::test_support::{far_from_busy, request, TestApp};
use axum::http::{Method, StatusCode};
use serde_json::{json, Value};

const URL: &str = "/api/v1/sunrise";

/// Two programmes: the previous one (from 90 min to 30 min ago) and the current one.
fn app() -> (TestApp, i64) {
    let app = TestApp::new();
    far_from_busy(&app.state);
    let now = now_ms() / 1000;
    let g = &of(&app.state).sunrise.guide;
    let c = |id: &str, name: &str, pre| Channel {
        id: id.into(),
        name: name.into(),
        number: 1,
        pre,
    };
    g.set_channels(
        &app.state.db,
        vec![c("SV1", "SRF 1", 240), c("SV2", "3+", 300)],
    )
    .unwrap();
    let e = |id: &str, a: i64, b: i64| json!({"id": id, "title": id, "startTime": now + a, "endTime": now + b});
    let json = json!({"entries": [{"channelId": "SV1", "events": [
        e("crid:old,imi:1", -5400, -1800), e("crid:new,imi:2", -1800, 1800)]}]})
    .to_string();
    // The times can span a segment boundary: put them in both.
    g.put(now, &json);
    g.put(now - 6 * 3600, &json);
    (app, now)
}

async fn post(app: &TestApp, path: &str, body: Value) -> StatusCode {
    request(
        &app.router,
        Method::POST,
        &format!("{URL}{path}"),
        Some(body),
    )
    .await
    .0
}
async fn view(app: &TestApp) -> Value {
    request(&app.router, Method::GET, URL, None).await.1
}
fn settle(app: &TestApp, behind: f64) {
    let s = of(&app.state).sunrise.shared();
    let now = now_ms();
    of(&app.state).sunrise.command(
        s.path.unwrap(),
        false,
        Some(now as f64 / 1000.0 - LIVE_EPOCH - behind),
        now,
    );
}
fn near(v: &Value, want: f64) {
    let got = v.as_f64().unwrap();
    assert!((got - want).abs() < 4.0, "{got} instead of {want}");
}

#[tokio::test]
async fn choosing_a_channel_opens_and_shows_channel_and_programme() {
    let (app, now) = app();
    assert_eq!(
        post(&app, "/play", json!({"channel": "SV1"})).await,
        StatusCode::NO_CONTENT
    );
    let v = view(&app).await;
    assert!(v["open"].is_i64());
    assert_eq!(v["path"], "/de/home/linearplayer/SV1/SRF%201");
    assert_eq!(v["pos"], Value::Null, "the player determines the position");
    settle(&app, 18.0);
    let p = &view(&app).await["playing"];
    assert_eq!(
        (&p["name"], &p["title"], &p["live"]),
        (&json!("SRF 1"), &json!("crid:new,imi:2"), &json!(true))
    );
    near(&p["time"], now as f64 - 18.0);
    for id in ["SV9", "../x", ""] {
        assert_eq!(
            post(&app, "/play", json!({"channel": id})).await,
            StatusCode::NOT_FOUND
        );
    }
}

#[tokio::test]
async fn seeking_goes_from_live_into_the_recording_and_back() {
    let (app, now) = app();
    post(&app, "/play", json!({"channel": "SV1"})).await;
    settle(&app, 18.0);
    // A little back: within the live player.
    post(&app, "/control", json!({"seek": -10})).await;
    let v = view(&app).await;
    assert!(v["path"].as_str().unwrap().contains("/linearplayer/"));
    near(&v["pos"], now as f64 - LIVE_EPOCH - 28.0);
    // Ten minutes back: the recording of the current programme, at the same point.
    post(&app, "/control", json!({"seek": -600})).await;
    let v = view(&app).await;
    assert_eq!(
        v["path"],
        "/de/home/replay/SV1/crid:new,imi:2/crid%3Anew%2Cimi%3A2/null"
    );
    near(&v["pos"], 240.0 + 1800.0 - 628.0);
    // Another half hour: the programme before.
    post(&app, "/control", json!({"seek": -1800})).await;
    let v = view(&app).await;
    assert!(v["path"].as_str().unwrap().contains("crid:old,imi:1"));
    near(&v["playing"]["time"], now as f64 - 2430.0);
    // Forward beyond the present: live.
    post(&app, "/control", json!({"seek": 7200})).await;
    let v = view(&app).await;
    assert!(v["path"].as_str().unwrap().contains("/linearplayer/"));
    assert_eq!(v["pos"], Value::Null);
}

#[tokio::test]
async fn common_distance_to_live() {
    let (app, now) = app();
    post(&app, "/play", json!({"channel": "SV1"})).await;
    let v = view(&app).await;
    let pos = |behind: f64| now as f64 - LIVE_EPOCH - behind;
    let body = json!({"path": v["path"], "paused": false, "pos": pos(16.0), "at": now * 1000, "settle": v["rev"]});
    post(&app, "/state", body).await;
    near(&view(&app).await["pos"], pos(LIVE_LAG));
    let body = json!({"path": v["path"], "paused": false, "pos": pos(35.0), "at": now * 1000});
    post(&app, "/state", body).await;
    near(&view(&app).await["pos"], pos(35.0));
}

#[tokio::test]
async fn from_the_start_pause_and_live() {
    let (app, now) = app();
    post(&app, "/play", json!({"channel": "SV1"})).await;
    settle(&app, 18.0);
    post(&app, "/control", json!("start")).await;
    let v = view(&app).await;
    near(&v["pos"], 240.0);
    near(&v["playing"]["time"], now as f64 - 1800.0);
    post(&app, "/control", json!("pause")).await;
    let v = view(&app).await;
    assert_eq!(v["paused"], true);
    near(&v["pos"], 240.0);
    post(&app, "/control", json!("play")).await;
    assert_eq!(view(&app).await["paused"], false);
    post(&app, "/control", json!("live")).await;
    assert!(view(&app).await["path"]
        .as_str()
        .unwrap()
        .contains("/linearplayer/"));
    // Live paused for five minutes: continue in the recording where the picture stopped.
    let s = &of(&app.state).sunrise;
    let pos = now as f64 - 300.0 - LIVE_EPOCH;
    s.command(s.shared().path.unwrap(), true, Some(pos), now_ms());
    post(&app, "/control", json!("play")).await;
    let v = view(&app).await;
    assert!(v["path"].as_str().unwrap().contains("crid:new,imi:2"));
    near(&v["playing"]["time"], now as f64 - 300.0);
    post(&app, "/control", json!("live")).await;
    // Already live but behind: just seek forward, no page change.
    settle(&app, 45.0);
    post(&app, "/control", json!("live")).await;
    near(&view(&app).await["pos"], now as f64 - LIVE_EPOCH - LIVE_LAG);
}

#[tokio::test]
async fn playback_continues_after_the_end_of_a_recording() {
    let (app, now) = app();
    let e = json!({"channel": "SV1", "event": "crid:old,imi:1"});
    assert_eq!(post(&app, "/play", e).await, StatusCode::NO_CONTENT);
    let s = &of(&app.state).sunrise;
    let path = s.shared().path.unwrap();
    s.command(path.clone(), false, Some(240.0 + 3590.0), now_ms());
    advance(&of(&app.state)).await;
    assert_eq!(s.shared().path.as_deref(), Some(path.as_str()), "10 s left");
    s.command(path.clone(), true, Some(240.0 + 3601.0), now_ms());
    advance(&of(&app.state)).await;
    assert_eq!(s.shared().path.as_deref(), Some(path.as_str()), "paused");
    s.command(path, false, Some(240.0 + 3601.0), now_ms());
    advance(&of(&app.state)).await;
    let v = view(&app).await;
    assert!(v["path"].as_str().unwrap().contains("crid:new,imi:2"));
    near(&v["playing"]["time"], now as f64 - 1800.0);
}

/// After an update the guide is empty, but the picture plays on.
#[tokio::test]
async fn a_restart_knows_which_part_of_the_guide_the_recording_needs() {
    let (app, now) = app();
    let db = &app.state.db;
    let e = json!({"channel": "SV1", "event": "crid:old,imi:1"});
    assert_eq!(post(&app, "/play", e).await, StatusCode::NO_CONTENT);
    let before = of(&app.state).sunrise;
    assert_eq!(before.recording_to_load(), None, "loaded");
    before.save(db, "a");
    // The second restart comes before the guide could be loaded.
    for _ in 0..2 {
        let after = Sunrise::default();
        after.load(db, "a");
        assert_eq!(after.recording_to_load(), Some(now - 5400));
        after.save(db, "a");
        let live = "/de/home/linearplayer/SV1/SRF%201";
        after.command(live.into(), false, None, now * 1000);
        assert_eq!(after.recording_to_load(), None, "live");
    }
}

/// When the clocks go back, the day has 25 hours; without `to` it stays at 24.
#[tokio::test]
async fn the_programme_of_a_long_day_is_complete() {
    let (app, now) = app();
    let from = now - 3 * 86_400;
    let e = |id: &str, h: f64| {
        let start = from + (h * 3600.0) as i64;
        json!({"id": id, "title": id, "startTime": start, "endTime": start + 1800})
    };
    let events = [e("first", 0.0), e("last", 24.5), e("next", 25.0)];
    let json = json!({"entries": [{"channelId": "SV1", "events": events}]}).to_string();
    for part in 0..=5 {
        let guide = &of(&app.state).sunrise.guide;
        guide.put(from + part * 6 * 3600, &json);
    }
    let ids = |to: Option<i64>| {
        let to = to.map(|h| format!("&to={}", from + h * 3600));
        let uri = format!(
            "{URL}/programme?channel=SV1&from={from}{}",
            to.unwrap_or_default()
        );
        let router = &app.router;
        async move {
            let (_, list) = request(router, Method::GET, &uri, None).await;
            let list = list.as_array().unwrap().iter();
            list.map(|e| e["id"].as_str().unwrap().to_string())
                .collect::<Vec<_>>()
        }
    };
    assert_eq!(ids(Some(25)).await, ["first", "last"]);
    assert_eq!(ids(Some(99)).await, ["first", "last"], "at most 25 hours");
    assert_eq!(ids(None).await, ["first"]);
}

#[tokio::test]
async fn without_an_open_window_nothing_can_be_controlled() {
    let (app, _) = app();
    assert_eq!(
        post(&app, "/control", json!("pause")).await,
        StatusCode::CONFLICT
    );
    // The source is always at full level; there is no command for it.
    let status = post(&app, "/control", json!({"volume": 20})).await;
    assert!(status.is_client_error(), "{status}");
    assert_eq!(view(&app).await["volume"], 100);
    // A channel without a picture: reported and withdrawn again.
    post(&app, "/play", json!({"channel": "SV2"})).await;
    let rev = view(&app).await["rev"].as_u64().unwrap();
    post(&app, "/failed", json!({"rev": rev - 1, "failed": true})).await;
    assert_eq!(view(&app).await["failed"], false, "outdated");
    post(&app, "/failed", json!({"rev": rev, "failed": true})).await;
    assert_eq!(view(&app).await["failed"], true);
    assert_eq!(
        post(&app, "/control", json!({"seek": -30})).await,
        StatusCode::CONFLICT,
        "no position yet"
    );
    post(&app, "/play", json!({"channel": "SV1"})).await;
    assert_eq!(view(&app).await["failed"], false);
}

#[tokio::test]
async fn channel_list_is_checked_and_persists() {
    let app = TestApp::new();
    let url = "/channels";
    let one = json!([{"id": "SV9", "name": "Wrong", "number": 1}]);
    assert_eq!(post(&app, url, one).await, StatusCode::CONFLICT, "closed");
    of(&app.state).sunrise.set(Some(1));
    assert_eq!(post(&app, url, json!([])).await, StatusCode::BAD_REQUEST);
    let list = json!([{"id": "SV2", "name": "Two", "number": 2, "pre": 300}, {"id": "a/b", "name": "bad"},
        {"id": "SV1", "name": "One", "number": 1}, {"id": "SV3", "name": "No number"}]);
    assert_eq!(post(&app, url, list).await, StatusCode::NO_CONTENT);
    let fresh = super::super::guide::Guide::default();
    let ids: Vec<_> = fresh
        .channels(&app.state.db)
        .iter()
        .map(|c| c.id.clone())
        .collect();
    assert_eq!(ids, ["SV1", "SV2", "SV3"]);
}

#[test]
fn addresses_as_the_page_writes_them() {
    assert_eq!(encode("3+ Family / Kids"), "3%2B%20Family%20%2F%20Kids");
    assert_eq!(encode("ü"), "%C3%BC");
    assert_eq!(encode(" "), "-");
    assert_eq!(
        target("/de/home/replay/SV1/crid:x,imi:1/T/null"),
        Some(("SV1", Some("crid:x,imi:1")))
    );
    assert_eq!(target("/de/home/linearplayer/SV1/T"), Some(("SV1", None)));
    assert_eq!(target("/de/home"), None);
}

#[tokio::test]
async fn seeking_in_a_recording_starts_exactly_there() {
    let (app, _) = app();
    post(&app, "/play", json!({"channel": "SV1"})).await;
    settle(&app, 700.0);
    let s = &of(&app.state).sunrise;
    let offset = || {
        let now = now_ms();
        s.shared().at - now
    };
    post(&app, "/control", json!({"seek": -30})).await;
    assert!(offset() > START_MS - 500, "a page change takes time");
    post(&app, "/control", json!({"seek": -30})).await;
    assert!(offset() <= 0, "the same page");
}

#[tokio::test]
async fn an_old_command_does_not_overwrite_a_newer_one() {
    let (app, now) = app();
    post(&app, "/play", json!({"channel": "SV1"})).await;
    let c = channel(&of(&app.state), "SV1").unwrap();
    let old = of(&app.state).sunrise.shared().rev;
    // The channel is switched while the programme is still loading.
    post(&app, "/play", json!({"channel": "SV2"})).await;
    go(&of(&app.state), &c, now as f64 - 900.0, false, old)
        .await
        .unwrap();
    assert!(view(&app).await["path"].as_str().unwrap().contains("/SV2/"));
    // And nothing that has been closed in the meantime opens again.
    let rev = of(&app.state).sunrise.shared().rev;
    close(&of(&app.state));
    go(&of(&app.state), &c, now as f64 - 900.0, false, rev)
        .await
        .unwrap();
    assert!(!view(&app).await["path"].to_string().contains("replay"));
}
