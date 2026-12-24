//! HTTP tests against the real router with a fake MDC server (`std::net::TcpListener` on
//! 127.0.0.1:0), never against real displays.

mod fake_mdc;
mod recovery;

use std::net::TcpListener;

use axum::http::{Method, StatusCode};
use serde_json::{json, Value};

use crate::test_support::{request, TestApp};
use fake_mdc::{fake_mdc, qm43c, FakeReply};
use recovery::recovery_done;

/// A port nobody listens on (bound, then released).
fn closed_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

async fn configure(app: &TestApp, list: Value) {
    let (s, b) = request(&app.router, Method::PUT, "/api/v1/displays", Some(list)).await;
    assert_eq!(s, StatusCode::OK, "{b}");
}

#[tokio::test]
async fn list_is_empty_without_config() {
    let app = TestApp::new();
    let (s, b) = request(&app.router, Method::GET, "/api/v1/displays", None).await;
    assert_eq!((s, b), (StatusCode::OK, json!([])));
}

#[tokio::test]
async fn list_reads_live_status_and_reports_errors_per_display() {
    let app = TestApp::new();
    // Energy saving "medium" (0x02).
    let mut gets = qm43c();
    gets.insert(0x92, FakeReply::Ack(vec![0x02]));
    let (port, frames) = fake_mdc(gets, vec![]);
    let dead = closed_port();
    configure(
        &app,
        json!([
            {"id":"left","name":"Left","host":"127.0.0.1","port":port},
            {"id":"gone","name":"Gone","host":"127.0.0.1","port":dead}
        ]),
    )
    .await;
    let (s, b) = request(&app.router, Method::GET, "/api/v1/displays", None).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(
        b[0],
        json!({
            "id":"left","name":"Left","host":"127.0.0.1","port":port,"display_id":0,
            "error": null,
            "recovering": false,
            "alert": null,
            "status": {
                "power": true, "volume": 20, "mute": false,
                "source": "dp1", "source_code": 0x25,
                "brightness": 70, "backlight": 25, "panel": true, "model": "QM43C",
                "energy_saving": "medium", "network_standby": true,
                "signal": true, "recovering": false
            }
        })
    );
    assert_eq!(b[1]["status"], Value::Null);
    assert!(
        b[1]["error"].as_str().unwrap().contains("unreachable"),
        "{b}"
    );
    // The active energy saving level is remembered per display.
    let lv = crate::db::kv_get(&app.state.db, "displays_es_level").unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&lv).unwrap(),
        json!({"left": 2})
    );
    // Exactly these eight GETs, in this order.
    assert_eq!(
        *frames.lock(),
        vec![
            vec![0xAA, 0x00, 0x00, 0x00, 0x00],
            vec![0xAA, 0x25, 0x00, 0x00, 0x25],
            vec![0xAA, 0x58, 0x00, 0x00, 0x58],
            vec![0xAA, 0xF9, 0x00, 0x00, 0xF9],
            vec![0xAA, 0x8A, 0x00, 0x00, 0x8A],
            vec![0xAA, 0x92, 0x00, 0x00, 0x92],
            vec![0xAA, 0xB5, 0x00, 0x00, 0xB5],
            vec![0xAA, 0x0D, 0x00, 0x00, 0x0D],
        ]
    );
}

/// "Add device": check the given device without storing it.
#[tokio::test]
async fn search_checks_one_host() {
    use std::io::Write;
    let app = TestApp::new();
    let check = |port: u16| {
        let body = json!({"host": " 127.0.0.1 ", "port": port});
        let router = app.router.clone();
        async move { request(&router, Method::POST, "/api/v1/displays/search", Some(body)).await }
    };
    let (port, frames) = fake_mdc(qm43c(), vec![]);
    assert_eq!(
        check(port).await,
        (
            StatusCode::OK,
            json!([{"host": "127.0.0.1", "model": "QM43C", "problem": null}])
        )
    );
    assert_eq!(*frames.lock(), vec![vec![0xAA, 0x8A, 0x00, 0x00, 0x8A]]);

    // "Secured Protocol" on: the display greets every client with a TLS request.
    let tls = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = tls.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let (mut s, _) = tls.accept().unwrap();
        s.write_all(b"MDCSTART<<TLS>>").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(300));
    });
    assert_eq!(check(port).await.1[0]["problem"], "secured");

    assert_eq!(check(closed_port()).await.1[0]["problem"], "silent");
    let (_, b) = request(&app.router, Method::GET, "/api/v1/displays", None).await;
    assert_eq!(b, json!([]), "nothing stored");
    let bad = json!({"host": "a b"});
    let (s, _) = request(
        &app.router,
        Method::POST,
        "/api/v1/displays/search",
        Some(bad),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn optional_reads_tolerate_nak() {
    let app = TestApp::new();
    let mut gets = qm43c();
    gets.insert(0x58, FakeReply::Nak(0x01));
    gets.remove(&0xF9);
    let (port, _) = fake_mdc(gets, vec![]);
    configure(
        &app,
        json!([{"id":"a","name":"A","host":"127.0.0.1","port":port}]),
    )
    .await;
    let (_, b) = request(&app.router, Method::GET, "/api/v1/displays", None).await;
    assert_eq!(b[0]["status"]["backlight"], Value::Null);
    assert_eq!(b[0]["status"]["panel"], Value::Null);
    assert_eq!(b[0]["status"]["brightness"], 70);
}

#[tokio::test]
async fn each_action_sends_exact_bytes() {
    let app = TestApp::new();
    let (port, frames) = fake_mdc(qm43c(), vec![]);
    configure(
        &app,
        json!([{"id":"m","name":"M","host":"127.0.0.1","port":port,"display_id":1}]),
    )
    .await;
    let cases: [(Value, [u8; 6]); 11] = [
        (
            json!({"action":"power","value":true}),
            [0xAA, 0x11, 0x01, 0x01, 0x01, 0x14],
        ),
        (
            json!({"action":"power","value":false}),
            [0xAA, 0x11, 0x01, 0x01, 0x00, 0x13],
        ),
        (
            json!({"action":"volume","value":20}),
            [0xAA, 0x12, 0x01, 0x01, 0x14, 0x28],
        ),
        (
            json!({"action":"mute","value":true}),
            [0xAA, 0x13, 0x01, 0x01, 0x01, 0x16],
        ),
        (
            json!({"action":"mute","value":false}),
            [0xAA, 0x13, 0x01, 0x01, 0x00, 0x15],
        ),
        (
            json!({"action":"source","value":"hdmi1"}),
            [0xAA, 0x14, 0x01, 0x01, 0x21, 0x37],
        ),
        (
            json!({"action":"source","value":"dp1"}),
            [0xAA, 0x14, 0x01, 0x01, 0x25, 0x3B],
        ),
        (
            json!({"action":"brightness","value":70}),
            [0xAA, 0x25, 0x01, 0x01, 0x46, 0x6D],
        ),
        (
            json!({"action":"backlight","value":100}),
            [0xAA, 0x58, 0x01, 0x01, 0x64, 0xBE],
        ),
        (
            json!({"action":"panel","value":true}),
            [0xAA, 0xF9, 0x01, 0x01, 0x00, 0xFB],
        ),
        (
            json!({"action":"panel","value":false}),
            [0xAA, 0xF9, 0x01, 0x01, 0x01, 0xFC],
        ),
    ];
    for (body, want) in &cases {
        frames.lock().clear();
        let (s, b) = request(
            &app.router,
            Method::POST,
            "/api/v1/displays/m?actor=manual",
            Some(body.clone()),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{body} -> {b}");
        recovery_done(&app, "m").await;
        assert_eq!(b["id"], "m");
        assert_eq!(b["action"], body["action"]);
        assert_eq!(b["value"], body["value"]);
        // Brightness and backlight read the energy saving mode first (here: off).
        let mut expect = vec![];
        if matches!(want[1], 0x25 | 0x58) {
            expect.push(vec![0xAA, 0x92, 0x01, 0x00, 0x93]);
        }
        expect.push(want.to_vec());
        // After a source change the recovery checks the signal (here it is present at once).
        if want[1] == 0x14 {
            expect.push(vec![0xAA, 0x0D, 0x01, 0x00, 0x0E]);
        }
        assert_eq!(*frames.lock(), expect, "{body}");
    }
    // Every action is in the audit log with its declared actor.
    let (_, ev) = request(
        &app.router,
        Method::GET,
        "/api/v1/events?category=display",
        None,
    )
    .await;
    let ev: Vec<&Value> = ev
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["action"] != "signal-recovery")
        .collect();
    assert_eq!(ev.len(), cases.len() + 1, "{ev:?}"); // + config
    assert!(ev
        .iter()
        .filter(|e| e["action"] != "config")
        .all(|e| e["actor"] == "manual" && e["result"] == "ok"));
}

#[tokio::test]
async fn nak_is_a_clear_400() {
    let app = TestApp::new();
    let (port, _) = fake_mdc(qm43c(), vec![0x14]);
    configure(
        &app,
        json!([{"id":"m","name":"Left","host":"127.0.0.1","port":port}]),
    )
    .await;
    let (s, b) = request(
        &app.router,
        Method::POST,
        "/api/v1/displays/m",
        Some(json!({"action":"source","value":"hdmi2"})),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let msg = b["error"]["message"].as_str().unwrap();
    assert!(msg.contains("Left") && msg.contains("NAK"), "{msg}");
}

#[tokio::test]
async fn unreachable_display_is_503() {
    let app = TestApp::new();
    let port = closed_port();
    configure(
        &app,
        json!([{"id":"m","name":"M","host":"127.0.0.1","port":port}]),
    )
    .await;
    let (s, _) = request(
        &app.router,
        Method::POST,
        "/api/v1/displays/m",
        Some(json!({"action":"power","value":true})),
    )
    .await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn action_validation() {
    let app = TestApp::new();
    let (port, frames) = fake_mdc(qm43c(), vec![]);
    configure(
        &app,
        json!([{"id":"m","name":"M","host":"127.0.0.1","port":port}]),
    )
    .await;
    let post = |uri: &'static str, body: Value| {
        let r = app.router.clone();
        async move { request(&r, Method::POST, uri, Some(body)).await.0 }
    };
    assert_eq!(
        post(
            "/api/v1/displays/nope",
            json!({"action":"power","value":true})
        )
        .await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        post("/api/v1/displays/m", json!({"action":"volume","value":101})).await,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        post(
            "/api/v1/displays/m",
            json!({"action":"source","value":"magicinfo"})
        )
        .await,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        post(
            "/api/v1/displays/m",
            json!({"action":"reboot","value":true})
        )
        .await,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        post("/api/v1/displays/m", json!({"value":true})).await,
        StatusCode::BAD_REQUEST
    );
    // None of these reached the display.
    assert!(frames.lock().is_empty());
}

#[tokio::test]
async fn put_validates_and_replaces() {
    let app = TestApp::new();
    let put = |body: Value| {
        let r = app.router.clone();
        async move { request(&r, Method::PUT, "/api/v1/displays", Some(body)).await }
    };
    for bad in [
        json!([{"id":"a","name":"A","host":"10.0.0.1"},{"id":"a","name":"B","host":"10.0.0.2"}]),
        json!([{"id":"a","name":"A","host":"not a host"}]),
        json!([{"id":"a/b","name":"A","host":"10.0.0.1"}]),
        json!([{"id":"a","name":"","host":"10.0.0.1"}]),
        json!([{"id":"a","name":"A","host":"10.0.0.1","port":0}]),
        json!([{"id":"a","name":"A","host":"10.0.0.1","extra":1}]),
        json!({"id":"a"}),
    ] {
        let (s, b) = put(bad.clone()).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{bad} -> {b}");
    }
    let (_, list) = request(&app.router, Method::GET, "/api/v1/displays", None).await;
    assert_eq!(list, json!([]));

    let (s, b) = put(json!([{"id":"qm43c","name":" Desk left ","host":"192.0.2.33"}])).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(
        b,
        json!([{"id":"qm43c","name":"Desk left","host":"192.0.2.33","port":1515,"display_id":0}])
    );
    let stored = crate::db::kv_get(&app.state.db, "displays").unwrap();
    assert_eq!(serde_json::from_str::<Value>(&stored).unwrap(), b);
    // An empty list is allowed (removes all).
    let (s, b) = put(json!([])).await;
    assert_eq!((s, b), (StatusCode::OK, json!([])));
}

#[tokio::test]
async fn backlight_overrides_energy_saving_first() {
    let app = TestApp::new();
    let mut gets = qm43c();
    gets.insert(0x92, FakeReply::Ack(vec![0x03]));
    let (port, frames) = fake_mdc(gets, vec![]);
    configure(
        &app,
        json!([{"id":"m","name":"M","host":"127.0.0.1","port":port}]),
    )
    .await;
    let (s, b) = request(
        &app.router,
        Method::POST,
        "/api/v1/displays/m?actor=manual",
        Some(json!({"action":"backlight","value":51})),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["energy_saving"], "off");
    assert_eq!(
        *frames.lock(),
        vec![
            vec![0xAA, 0x92, 0x00, 0x00, 0x92],
            vec![0xAA, 0x92, 0x00, 0x01, 0x00, 0x93],
            vec![0xAA, 0x58, 0x00, 0x01, 0x33, 0x8C],
        ]
    );
    // The previous level is remembered, the override is in the audit log.
    let lv = crate::db::kv_get(&app.state.db, "displays_es_level").unwrap();
    assert_eq!(serde_json::from_str::<Value>(&lv).unwrap(), json!({"m": 3}));
    let (_, ev) = request(
        &app.router,
        Method::GET,
        "/api/v1/events?category=display",
        None,
    )
    .await;
    let detail = ev[0]["detail"].as_str().unwrap();
    assert!(detail.contains("energy saving high→off"), "{detail}");
}

#[tokio::test]
async fn brightness_without_energy_saving_sends_no_override() {
    let app = TestApp::new();
    let (port, frames) = fake_mdc(qm43c(), vec![]);
    configure(
        &app,
        json!([{"id":"m","name":"M","host":"127.0.0.1","port":port}]),
    )
    .await;
    let (s, b) = request(
        &app.router,
        Method::POST,
        "/api/v1/displays/m",
        Some(json!({"action":"brightness","value":71})),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["energy_saving"], "off");
    assert_eq!(
        *frames.lock(),
        vec![
            vec![0xAA, 0x92, 0x00, 0x00, 0x92],
            vec![0xAA, 0x25, 0x00, 0x01, 0x47, 0x6D],
        ]
    );
}

#[tokio::test]
async fn energy_saving_toggle_restores_last_level() {
    let app = TestApp::new();
    let (port, frames) = fake_mdc(qm43c(), vec![]);
    configure(
        &app,
        json!([{"id":"m","name":"M","host":"127.0.0.1","port":port}]),
    )
    .await;
    let es = |v: bool| {
        let r = app.router.clone();
        async move {
            request(
                &r,
                Method::POST,
                "/api/v1/displays/m",
                Some(json!({"action":"energy_saving","value":v})),
            )
            .await
        }
    };
    // No remembered level: medium (0x02).
    let (s, b) = es(true).await;
    assert_eq!((s, &b["energy_saving"]), (StatusCode::OK, &json!("medium")));
    assert_eq!(
        *frames.lock(),
        vec![vec![0xAA, 0x92, 0x00, 0x01, 0x02, 0x95]]
    );
    // The remembered level high (0x03) is restored.
    crate::db::kv_set(&app.state.db, "displays_es_level", r#"{"m":3}"#);
    frames.lock().clear();
    let (_, b) = es(true).await;
    assert_eq!(b["energy_saving"], "high");
    assert_eq!(
        *frames.lock(),
        vec![vec![0xAA, 0x92, 0x00, 0x01, 0x03, 0x96]]
    );
    frames.lock().clear();
    let (_, b) = es(false).await;
    assert_eq!(b["energy_saving"], "off");
    assert_eq!(
        *frames.lock(),
        vec![vec![0xAA, 0x92, 0x00, 0x01, 0x00, 0x93]]
    );
}

#[tokio::test]
async fn alert_clears_when_display_reads_as_on() {
    let app = TestApp::new();
    let (port, _) = fake_mdc(qm43c(), vec![]);
    configure(
        &app,
        json!([{"id":"m","name":"M","host":"127.0.0.1","port":port}]),
    )
    .await;
    crate::plugins::displays::of(&app.state)
        .displays
        .set_alert("m", "off-after-recovery");
    let (_, b) = request(&app.router, Method::GET, "/api/v1/displays", None).await;
    assert_eq!(b[0]["alert"], Value::Null, "STATUS reports power=on");
}

/// Switched off: no route and no trace on the pages; the list stays.
#[tokio::test]
async fn without_the_plugin_nothing_answers_and_the_list_stays() {
    let app = TestApp::without_plugins();
    let list = r#"[{"id":"m","name":"M","host":"127.0.0.1"}]"#;
    crate::db::kv_set(&app.state.db, "displays", list);
    crate::setup::update(&app.state.db, |s| s.displays = true);
    for (method, path) in [
        (Method::GET, "/api/v1/displays"),
        (Method::PUT, "/api/v1/displays"),
        (Method::GET, "/api/v1/displays/alerts"),
        (Method::POST, "/api/v1/displays/search"),
        (Method::POST, "/api/v1/displays/m"),
    ] {
        let (s, _) = request(&app.router, method, path, Some(json!([]))).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{path}");
    }
    let (_, b) = request(&app.router, Method::GET, "/api/v1/devices", None).await;
    assert_eq!(b["displays"], false);
    let (_, html) = request(&app.router, Method::GET, "/devices", None).await;
    assert!(!html.as_str().unwrap().contains("displays-box"));
    let kept = crate::db::kv_get(&app.state.db, "displays");
    assert_eq!(kept.as_deref(), Some(list));
}

/// From a version that did not note it, or from a restored backup: the list decides.
#[tokio::test]
async fn the_start_notes_whether_there_are_displays() {
    let app = TestApp::new();
    let there = || crate::setup::get(&app.state.db).displays;
    for (list, expected) in [
        (r#"[{"id":"m","name":"M","host":"127.0.0.1"}]"#, true),
        ("[]", false),
    ] {
        crate::db::kv_set(&app.state.db, "displays", list);
        app.state.plugins.start(&app.state);
        assert_eq!(there(), expected, "{list}");
    }
}
