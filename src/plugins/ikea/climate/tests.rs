use super::*;
use crate::test_support::{build_request, request, TestApp};
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Method, StatusCode};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::net::SocketAddr;
use tower::ServiceExt;

const T: i64 = 1_800_000_000;

fn sensor(id: &str, room: &str, temp: Value, humidity: Value) -> Value {
    json!({"id": id, "room": room, "kind": "sensor", "sensor": "climate",
           "temp_c": temp, "humidity": humidity})
}

fn climate(devices: Value) -> Climate {
    let c = Climate::default();
    c.take(&devices.to_string(), T);
    c
}

fn values(c: &Climate, room: &str, now: i64) -> Option<(Option<f64>, Option<f64>)> {
    c.room(room, now).map(|r| (r.temp_c, r.humidity))
}

#[test]
fn each_room_has_its_value_and_hue_bridge_rooms_do_not_count() {
    let c = climate(json!([
        sensor("a", "Office", json!(21.5), json!(45)),
        sensor("b", "Kitchen & Dining", json!(23), json!(50)),
        {"id": "l", "room": "Hallway", "kind": "light"},
        {"id": "hue_1", "room": "Bedroom", "kind": "light", "source": "hue"},
        {"id": 7, "room": "broken"},
    ]));
    assert_eq!(values(&c, "office ", T), Some((Some(21.5), Some(45.0))));
    assert_eq!(c.room("OFFICE", T).unwrap().room, "Office");
    assert_eq!(
        values(&c, "Kitchen & Dining", T),
        Some((Some(23.0), Some(50.0)))
    );
    assert_eq!(values(&c, "Hallway", T), None);
    assert_eq!(values(&c, "", T), None);
    let rooms: Vec<String> = c.0.lock().rooms.iter().cloned().collect();
    assert_eq!(rooms, ["Hallway", "Kitchen & Dining", "Office"]);
}

#[test]
fn readings_per_room_are_current_and_have_a_room() {
    let c = climate(json!([
        sensor("a", "Office", json!(21.5), json!(45)),
        sensor("b", "Kitchen & Dining", json!(23), json!(null)),
        sensor("c", "Office", json!(30), json!(60)),
        sensor("d", "", json!(18), json!(70)),
        {"id": "l", "room": "Hallway", "kind": "light"},
    ]));
    let seen: Vec<_> = c
        .measured(T)
        .into_iter()
        .map(|r| (r.room, r.temp_c, r.humidity))
        .collect();
    assert_eq!(
        seen,
        [
            ("Kitchen & Dining".to_string(), Some(23.0), None),
            ("Office".to_string(), Some(21.5), Some(45.0)),
        ]
    );
    assert_eq!(c.measured(T + MAX_AGE_SECS + 1), []);
}

#[test]
fn with_several_sensors_the_lowest_id_with_a_value_wins() {
    let b = sensor("b", "R", json!(25), json!(60));
    let c = climate(json!([b, sensor("a", "R", json!(20), Value::Null)]));
    assert_eq!(values(&c, "R", T), Some((Some(20.0), Some(60.0))));
    // The order of the list does not matter.
    let c = climate(json!([sensor("a", "R", json!(20), Value::Null), b]));
    assert_eq!(values(&c, "R", T), Some((Some(20.0), Some(60.0))));
}

#[test]
fn dropout_is_invisible_but_outdated_value_disappears() {
    let c = climate(json!([sensor("a", "R", json!(20), json!(40))]));
    c.take(
        &json!([sensor("a", "R", Value::Null, json!(41))]).to_string(),
        T + 60,
    );
    c.take("ERR", T + 90);
    assert_eq!(
        values(&c, "R", T + MAX_AGE_SECS),
        Some((Some(20.0), Some(41.0)))
    );
    assert_eq!(
        values(&c, "R", T + MAX_AGE_SECS + 1),
        Some((None, Some(41.0)))
    );
    assert_eq!(values(&c, "R", T + MAX_AGE_SECS + 61), None);
}

#[test]
fn measurement_time_of_the_hub_counts() {
    let at = |secs: i64| {
        let mut s = sensor("a", "R", json!(20), json!(40));
        s["last_seen"] = json!(chrono::DateTime::from_timestamp(secs, 0)
            .unwrap()
            .to_rfc3339());
        climate(json!([s]))
    };
    assert_eq!(values(&at(T - MAX_AGE_SECS - 1), "R", T), None);
    assert!(values(&at(T - MAX_AGE_SECS), "R", T).is_some());
    // The hub's clock is ahead: counts as measured now, not longer.
    assert_eq!(values(&at(T + 9999), "R", T + MAX_AGE_SECS + 1), None);
}

#[test]
fn impossible_values_do_not_count() {
    let c = climate(json!([sensor("a", "R", json!(-327.68), json!(655.35))]));
    assert_eq!(values(&c, "R", T), None);
    let c = climate(json!([sensor("a", "R", json!(-10), json!(100))]));
    assert_eq!(values(&c, "R", T), Some((Some(-10.0), Some(100.0))));
}

// ------------------------------ Stream and assignment --------------------------

const A: &str = "10.0.0.1";
const B: &str = "10.0.0.2";

/// Opens the live stream like a wall display with address `ip`.
async fn open(app: &TestApp, query: &str, ip: &str, behind_proxy: Option<&str>) -> Body {
    let mut req = build_request(Method::GET, &format!("/api/v1/audio/events{query}"), None);
    let peer: SocketAddr = format!("{ip}:5000").parse().unwrap();
    req.extensions_mut().insert(ConnectInfo(peer));
    if let Some(client) = behind_proxy {
        let h = req.headers_mut();
        h.insert("x-forwarded-proto", "https".parse().unwrap());
        h.insert("x-forwarded-for", client.parse().unwrap());
    }
    let r = app.router.clone().oneshot(req).await.unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    r.into_body()
}

/// Reads up to the `ping` event (15 s of silence, paused clock) and returns the `climate`
/// events seen.
async fn climates(body: &mut Body) -> Vec<Value> {
    let mut text = String::new();
    while !text.contains("event: ping") {
        let f = body.frame().await.unwrap().unwrap().into_data().unwrap();
        text.push_str(&String::from_utf8_lossy(&f));
    }
    text.split("\n\n")
        .filter_map(|e| e.strip_prefix("event: climate\ndata: "))
        .map(|d| serde_json::from_str(d).unwrap())
        .collect()
}

fn feed(app: &TestApp, office: f64) {
    let list = json!([
        sensor("a", "Office", json!(office), json!(45)),
        sensor("b", "Kitchen & Dining", json!(23), json!(50)),
    ]);
    let ikea = app.state.plugins.find::<crate::plugins::ikea::Ikea>();
    ikea.climate.take(&list.to_string(), now());
    app.state.infra.live.publish(LiveEvent::Walls(EVENT));
}

async fn put(app: &TestApp, wall: &str, body: Value) -> StatusCode {
    let uri = format!("/api/v1/climate/walls/{wall}");
    request(&app.router, Method::PUT, &uri, Some(body)).await.0
}

fn office(temp: f64) -> Value {
    json!({"room": "Office", "temp_c": temp, "humidity": 45.0})
}

#[tokio::test(start_paused = true)]
async fn wall_shows_only_its_room_and_follows_the_choice_at_once() {
    let app = TestApp::new();
    feed(&app, 21.5);
    let mut a = open(&app, "?wall=1", A, None).await;
    let mut b = open(&app, "?wall=1", B, None).await;
    let mut settings = open(&app, "", A, None).await;
    assert_eq!(climates(&mut a).await, [Value::Null], "no room yet");
    assert_eq!(climates(&mut b).await, [Value::Null]);

    let status = put(&app, A, json!({"room": "Office"})).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(climates(&mut a).await, [office(21.5)]);
    assert_eq!(
        climates(&mut b).await,
        [] as [Value; 0],
        "does not concern B"
    );

    feed(&app, 21.5);
    assert_eq!(climates(&mut a).await, [] as [Value; 0], "unchanged");
    feed(&app, 22.0);
    assert_eq!(climates(&mut a).await, [office(22.0)]);

    put(&app, A, json!({"room": null})).await;
    assert_eq!(climates(&mut a).await, [Value::Null]);
    assert_eq!(climates(&mut settings).await, [] as [Value; 0]);
}

#[tokio::test(start_paused = true)]
async fn new_appointments_and_weather_are_only_sent_to_walls() {
    let app = TestApp::new();
    for (query, expected) in [("?wall=1", 2), ("", 0)] {
        let mut body = open(&app, query, A, None).await;
        for what in ["appointments", "weather"] {
            app.state.infra.live.publish(LiveEvent::Refreshed(what));
        }
        let mut text = String::new();
        while !text.contains("event: ping") {
            let f = body.frame().await.unwrap().unwrap().into_data().unwrap();
            text.push_str(&String::from_utf8_lossy(&f));
        }
        let seen = ["appointments", "weather"]
            .iter()
            .filter(|w| text.contains(&format!("event: {w}\ndata: 1\n")))
            .count();
        assert_eq!(seen, expected, "{query}: {text}");
    }
}

#[tokio::test(start_paused = true)]
async fn choice_survives_reconnect_and_room_in_the_link_wins() {
    let app = TestApp::new();
    feed(&app, 21.5);
    put(&app, A, json!({"room": "Office"})).await;
    assert!(db::kv_get(&app.state.db, KV_KEY).is_some());
    let mut a = open(&app, "?wall=1", A, None).await;
    assert_eq!(climates(&mut a).await, [office(21.5)]);
    let mut other = open(&app, "?wall=1&room=kitchen%20%26%20dining", A, None).await;
    assert_eq!(climates(&mut other).await[0]["temp_c"], 23.0);
}

/// Nobody can pose as another wall display through a header.
#[tokio::test(start_paused = true)]
async fn forwarded_addresses_do_not_count() {
    let app = TestApp::new();
    feed(&app, 21.5);
    put(&app, A, json!({"room": "Office"})).await;
    let mut a = open(&app, "?wall=1", "127.0.0.1", Some(A)).await;
    assert_eq!(climates(&mut a).await, [Value::Null]);
}

async fn walls(app: &TestApp) -> Value {
    let (status, v) = request(&app.router, Method::GET, "/api/v1/climate/walls", None).await;
    assert_eq!(status, StatusCode::OK);
    v
}

#[tokio::test]
async fn list_shows_walls_with_room_value_and_connection() {
    let app = TestApp::new();
    feed(&app, 21.5);
    let a = open(&app, "?wall=1", A, None).await;
    let _settings = open(&app, "", "10.0.0.8", None).await;
    let _fixed = open(&app, "?wall=1&room=x", "10.0.0.9", None).await;
    put(&app, B, json!({"room": "Attic"})).await;
    put(&app, A, json!({"room": "Office"})).await;
    let v = walls(&app).await;
    assert_eq!(v["rooms"], json!(["Kitchen & Dining", "Office"]));
    let short = |v: &Value| -> Vec<Value> {
        v["walls"]
            .as_array()
            .unwrap()
            .iter()
            .map(|w| json!([w["address"], w["room"], w["connected"], w["temp_c"]]))
            .collect()
    };
    assert_eq!(
        short(&v),
        [
            json!([A, "Office", true, 21.5]),
            json!([B, "Attic", false, null]),
        ]
    );
    // Disconnected: stays listed as recent, even without a room.
    drop(a);
    put(&app, A, json!({"room": null})).await;
    assert_eq!(short(&walls(&app).await)[0], json!([A, null, false, null]));
}

#[tokio::test]
async fn readings_do_not_reveal_addresses() {
    let app = TestApp::new();
    let get = || request(&app.router, Method::GET, "/api/v1/climate", None);
    assert_eq!(get().await, (StatusCode::OK, json!([])));
    feed(&app, 21.5);
    put(&app, A, json!({"room": "Office"})).await;
    let kitchen = json!({"room": "Kitchen & Dining", "temp_c": 23.0, "humidity": 50.0});
    assert_eq!(get().await.1, json!([kitchen, office(21.5)]));
}

#[tokio::test]
async fn nonsense_is_rejected() {
    let app = TestApp::new();
    for (wall, body) in [
        ("wall-1", json!({"room": "R"})),
        (A, json!({"room": " "})),
        (A, json!({"room": "x".repeat(101)})),
        (A, json!({"room": 5})),
    ] {
        assert_eq!(put(&app, wall, body).await, StatusCode::BAD_REQUEST);
    }
    assert_eq!(db::kv_get(&app.state.db, KV_KEY), None);
}

#[tokio::test]
async fn host_name_without_domain() {
    let name = host_name("127.0.0.1".parse().unwrap()).await;
    assert_eq!(name.as_deref(), Some("localhost"));
}

#[tokio::test]
async fn motion_without_daemon_is_503_in_the_error_envelope() {
    let app = TestApp::new();
    crate::setup::update(&app.state.db, |s| s.ikea = true);
    let (s, b) = request(&app.router, Method::GET, "/api/v1/motion", None).await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(b["error"]["message"], "Lights are offline");
    assert_eq!(b["error"]["code"], "lamps_offline");
}

/// The plugin is off: a wall display is still connected, but hears nothing about the climate.
#[tokio::test(start_paused = true)]
async fn off_sends_nothing_to_walls_and_keeps_the_choice() {
    let nowhere = std::path::Path::new("/nonexistent");
    let app = TestApp::with_lamps(&["ikea"], nowhere);
    db::kv_set(&app.state.db, KV_KEY, r#"{"10.0.0.1":"Office"}"#);
    let mut a = open(&app, "?wall=1", A, None).await;
    app.state.infra.live.publish(LiveEvent::Walls(EVENT));
    assert_eq!(climates(&mut a).await, [] as [Value; 0]);
    assert_eq!(
        put(&app, A, json!({"room": "R"})).await,
        StatusCode::NOT_FOUND
    );
    assert!(db::kv_get(&app.state.db, KV_KEY)
        .unwrap()
        .contains("Office"));
}
