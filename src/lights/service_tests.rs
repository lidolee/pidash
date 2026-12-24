//! PiDash with a lamp service: a made-up one from today and one from before the switches.

use std::path::PathBuf;
use std::sync::Arc;

use axum::http::{Method, StatusCode};
use parking_lot::Mutex;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;

use crate::test_support::{request, TestApp};

/// Both hubs are paired; one room has lamps of both, and the hubs take turns in the list.
const DEVICES: &str = r#"[{"id":"a_1","room":"Den","kind":"light"},{"id":"hue_b","room":"Den","kind":"light","source":"hue"},{"id":"c_1","room":"Den","kind":"sensor","sensor":"climate","temp_c":21.5},{"id":"hue_d","room":"Den","kind":"remote","source":"hue"}]"#;

struct Service {
    socket: PathBuf,
    /// Every line received.
    lines: Arc<Mutex<Vec<String>>>,
}

impl Service {
    /// `knows_hubs`: the service understands `hubs …`. Like the real one it then leaves out the
    /// devices of hubs that are not named.
    fn start(name: &str, knows_hubs: bool) -> Self {
        let file = format!("pidash-lamps-{}-{name}.sock", std::process::id());
        let socket = std::env::temp_dir().join(file);
        let _ = std::fs::remove_file(&socket);
        let listener = UnixListener::bind(&socket).unwrap();
        let lines: Arc<Mutex<Vec<String>>> = Arc::default();
        let seen = lines.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let mut stream = BufReader::new(stream);
                let mut line = String::new();
                stream.read_line(&mut line).await.unwrap();
                seen.lock().push(line.trim_end().to_string());
                let reply = answer(line.trim_end(), knows_hubs);
                let _ = stream.write_all(format!("{reply}\n").as_bytes()).await;
            }
        });
        Self { socket, lines }
    }

    fn lines(&self) -> Vec<String> {
        std::mem::take(&mut self.lines.lock())
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.socket);
    }
}

fn answer(line: &str, knows_hubs: bool) -> String {
    let (hubs, cmd) = match line.strip_prefix("hubs ") {
        Some(_) if !knows_hubs => return "ERR: unknown cmd hubs".into(),
        Some(rest) => rest.split_once(' ').unwrap(),
        None => ("ikea,hue", line),
    };
    let on = |hub: &str| hubs.split(',').any(|h| h == hub);
    match cmd.split(' ').next().unwrap() {
        "devices" => {
            let all: Vec<Value> = serde_json::from_str(DEVICES).unwrap();
            let ours = |d: &Value| on(d["source"].as_str().unwrap_or("ikea"));
            match all.iter().all(ours) {
                true => DEVICES.into(),
                false => Value::from_iter(all.into_iter().filter(ours)).to_string(),
            }
        }
        "setup" => r#"{"ikea": true, "hue": true}"#.into(),
        "status" => r#"{"ceiling": "ON"}"#.into(),
        "motion" => r#"{"sensors": {}, "last_motion": null}"#.into(),
        "pair-status" => r#"{"hub": null, "state": "idle"}"#.into(),
        "group" | "device" => "ON".into(),
        _ => "OK".into(),
    }
}

async fn call(app: &TestApp, method: Method, uri: &str) -> (u16, Value) {
    let body = (method == Method::POST).then(|| json!({"action": "on"}));
    let (status, body) = request(&app.router, method, uri, body).await;
    (status.as_u16(), body)
}

async fn get(app: &TestApp, uri: &str) -> Value {
    let (status, body) = call(app, Method::GET, uri).await;
    assert_eq!(status, 200, "{uri}: {body}");
    body
}

async fn ids(app: &TestApp) -> Vec<String> {
    let list = get(app, "/api/v1/lights/devices").await;
    let id = |d: &Value| d["id"].as_str().unwrap().to_string();
    list.as_array().unwrap().iter().map(id).collect()
}

/// Which status switching a lamp of each hub and a group gives.
async fn switched(app: &TestApp) -> [u16; 3] {
    let mut out = [0; 3];
    for (n, uri) in [
        "/api/v1/light-devices/a_1",
        "/api/v1/light-devices/hue_b",
        "/api/v1/lights/ceiling/on",
    ]
    .iter()
    .enumerate()
    {
        out[n] = call(app, Method::POST, uri).await.0;
    }
    out
}

#[tokio::test]
async fn both_hubs_answer_unchanged_and_every_command_names_them() {
    let service = Service::start("both", true);
    let app = TestApp::with_lamps(&[], &service.socket);
    let list = super::devices(&app.state).await.unwrap();
    assert_eq!(list, DEVICES, "passed on byte by byte");
    assert_eq!(switched(&app).await, [200; 3]);
    let lines = service.lines();
    assert_eq!(lines.len(), 4);
    for line in lines {
        let hubs = line.strip_prefix("hubs ").unwrap().split(' ').next();
        let mut hubs: Vec<_> = hubs.unwrap().split(',').collect();
        hubs.sort_unstable();
        assert_eq!(hubs, ["hue", "ikea"], "{line}");
    }
}

/// The same with a service that names no hubs itself: until it has been restarted after an update.
#[tokio::test]
async fn one_hub_off_shows_only_the_other_one() {
    for knows_hubs in [true, false] {
        let service = Service::start(&format!("one-{knows_hubs}"), knows_hubs);
        let app = TestApp::with_lamps(&["hue"], &service.socket);
        assert_eq!(ids(&app).await, ["a_1", "c_1"]);
        let devices = get(&app, "/api/v1/devices").await;
        assert_eq!(
            (&devices["ikea"], &devices["hue"]),
            (&json!(true), &json!(false))
        );
        assert_eq!(get(&app, "/api/v1/lights").await, json!({"ceiling": "ON"}));
        service.lines();
        assert_eq!(switched(&app).await, [200, 404, 200]);
        let sent = service.lines();
        assert!(!sent.iter().any(|l| l.contains("hue_b")), "{sent:?}");
        assert!(
            sent.contains(&"hubs ikea device a_1 on".to_string()),
            "{sent:?}"
        );
        // What is paired is remembered for the day it is switched on again.
        assert!(crate::setup::get(&app.state.db).hue);

        let app = TestApp::with_lamps(&["ikea"], &service.socket);
        assert_eq!(get(&app, "/api/v1/devices").await["hue"], true);
        assert_eq!(ids(&app).await, ["hue_b", "hue_d"]);
        assert_eq!(get(&app, "/api/v1/lights").await, json!({}), "no groups");
        assert_eq!(switched(&app).await, [404, 200, 404]);
        for uri in ["/api/v1/motion", "/api/v1/climate", "/api/v1/climate/walls"] {
            assert_eq!(call(&app, Method::GET, uri).await.0, 404, "{uri}");
        }
    }
}

#[tokio::test]
async fn a_service_from_before_the_switches_keeps_working() {
    let service = Service::start("old", false);
    let app = TestApp::with_lamps(&[], &service.socket);
    assert_eq!(ids(&app).await, ["a_1", "hue_b", "c_1", "hue_d"]);
    assert_eq!(switched(&app).await, [200; 3]);
    let add = request(
        &app.router,
        Method::POST,
        "/api/v1/devices/hue",
        Some(json!({})),
    )
    .await;
    assert_eq!(add.0, StatusCode::NO_CONTENT);
    assert!(service.lines().contains(&"pair hue".to_string()));
}

#[tokio::test]
async fn both_off_never_connects_to_the_service() {
    let service = Service::start("off", true);
    let app = TestApp::with_lamps(&["hue", "ikea"], &service.socket);
    // Used before, and nothing is reported as missing.
    crate::setup::update(&app.state.db, |s| (s.ikea, s.hue) = (true, true));
    assert_eq!(get(&app, "/api/v1/lights/devices").await, json!([]));
    assert_eq!(get(&app, "/api/v1/lights").await, json!({}));
    assert_eq!(get(&app, "/api/v1/problems").await, json!([]));
    let devices = get(&app, "/api/v1/devices").await;
    assert_eq!(
        (&devices["ikea"], &devices["hue"]),
        (&json!(false), &json!(false))
    );
    assert_eq!(switched(&app).await, [404; 3]);
    for hub in ["ikea", "hue"] {
        for method in [Method::POST, Method::DELETE] {
            let uri = format!("/api/v1/devices/{hub}");
            assert_eq!(call(&app, method, &uri).await.0, 404, "{hub}");
        }
    }
    for method in [Method::GET, Method::DELETE] {
        assert_eq!(call(&app, method, "/api/v1/devices/pairing").await.0, 404);
    }
    let tasks = app.state.plugins.tasks(&app.state);
    assert!(tasks.iter().all(|t| t.name != "climate"));
    assert!(crate::setup::get(&app.state.db).lights(), "remembered");
    assert_eq!(service.lines(), [] as [String; 0]);
}

/// Removing one hub leaves the climate of the other one alone.
#[tokio::test]
async fn removing_a_hub() {
    let service = Service::start("remove", true);
    let app = TestApp::with_lamps(&[], &service.socket);
    let sensor = r#"[{"id":"c_1","room":"Den","sensor":"climate","temp_c":21.5}]"#;
    let wall = "10.0.0.1".parse().unwrap();
    crate::plugins::ikea_prepare(&app.state, sensor, wall, "Den");
    for (hub, rooms) in [("hue", 1), ("ikea", 0)] {
        let uri = format!("/api/v1/devices/{hub}");
        assert_eq!(call(&app, Method::DELETE, &uri).await.0, 204);
        let left = get(&app, "/api/v1/climate").await;
        assert_eq!(left.as_array().unwrap().len(), rooms, "{hub}");
        let sent = service.lines();
        assert!(
            sent.iter().any(|l| l.ends_with(&format!(" forget {hub}"))),
            "{sent:?}"
        );
    }
}
