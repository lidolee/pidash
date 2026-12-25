use std::path::PathBuf;

use axum::http::Method;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;
use tokio::sync::watch;

use super::*;
use crate::test_support::{request, TestApp};

const CEILING: &str = "/api/v1/lights/ceiling/blink?on_ms=300&cycles=1";

/// A lamp service whose first answer comes when the test sends it; all others are `ON`.
struct Service {
    socket: PathBuf,
    asked: watch::Receiver<usize>,
}

impl Service {
    fn start(name: &str, first: tokio::sync::oneshot::Receiver<&'static str>) -> Self {
        let file = format!("pidash-blink-{}-{name}.sock", std::process::id());
        let socket = std::env::temp_dir().join(file);
        let _ = std::fs::remove_file(&socket);
        let listener = UnixListener::bind(&socket).unwrap();
        let (count, asked) = watch::channel(0);
        tokio::spawn(async move {
            let mut first = Some(first);
            while let Ok((stream, _)) = listener.accept().await {
                let mut stream = BufReader::new(stream);
                stream.read_line(&mut String::new()).await.unwrap();
                count.send_modify(|n| *n += 1);
                let reply = match first.take() {
                    Some(first) => first.await.unwrap_or("ON"),
                    None => "ON",
                };
                let _ = stream.write_all(format!("{reply}\n").as_bytes()).await;
            }
        });
        Self { socket, asked }
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.socket);
    }
}

async fn post(app: &TestApp) -> (u16, Value) {
    let (status, body) = request(&app.router, Method::POST, CEILING, None).await;
    (status.as_u16(), body)
}

/// Two calls at once, the second while the first command is still under way.
async fn two_calls(name: &str, reply: &'static str) -> [(u16, Value); 2] {
    let (answer, first) = tokio::sync::oneshot::channel();
    let mut service = Service::start(name, first);
    let app = TestApp::with_lamps(&[], &service.socket);
    let second = async {
        service.asked.wait_for(|n| *n == 1).await.unwrap();
        post(&app).await
    };
    let answered = async {
        tokio::time::sleep(Duration::from_millis(200)).await;
        answer.send(reply).unwrap();
    };
    let (first, second, ()) = tokio::join!(post(&app), second, answered);
    [first, second]
}

#[tokio::test]
async fn a_second_call_does_not_promise_a_warning_that_fails() {
    let [first, second] = two_calls("fails", "ERR: den did not switch").await;
    assert_eq!((first.0, second.0), (503, 503));
    assert_eq!(first.1, second.1);
}

#[tokio::test]
async fn a_second_call_waits_for_the_warning_and_gets_the_time_left() {
    let [first, second] = two_calls("works", "ON").await;
    assert_eq!((first.0, second.0), (202, 202));
    assert_eq!(second.1["coalesced"], true);
    let ms = |answer: &Value| answer["duration_ms"].as_u64().unwrap();
    assert!((1..=ms(&first.1)).contains(&ms(&second.1)), "{}", second.1);
}

/// The caller hangs up before the lamp has answered: the next one starts the warning itself.
#[tokio::test]
async fn a_waiting_call_takes_over_from_one_that_was_cut_off() {
    let (answer, first) = tokio::sync::oneshot::channel();
    let mut service = Service::start("cut", first);
    let app = TestApp::with_lamps(&[], &service.socket);
    let cut = tokio::time::timeout(Duration::from_millis(200), post(&app));
    let second = async {
        service.asked.wait_for(|n| *n == 1).await.unwrap();
        post(&app).await
    };
    let release = async {
        tokio::time::sleep(Duration::from_millis(400)).await;
        drop(answer);
    };
    let (cut, second, ()) = tokio::join!(cut, second, release);
    assert!(cut.is_err());
    assert_eq!(second.0, 202, "{}", second.1);
    assert_eq!(second.1["coalesced"], Value::Null);
}

#[tokio::test]
async fn blink_without_daemon_is_503_and_releases_the_group() {
    let app = TestApp::new();
    let (s, b) = post(&app).await;
    assert_eq!(s, 503);
    assert_eq!(b["error"]["message"], "Lights are offline");
    assert!(matches!(
        app.state.blinking.begin("ceiling"),
        Begin::First(_)
    ));
}

#[test]
fn blink_coalesced_dto_json_is_stable() {
    let dto = BlinkCoalescedDto {
        coalesced: true,
        duration_ms: 700,
        group: "ceiling".into(),
    };
    let want = json!({ "group": "ceiling", "coalesced": true, "duration_ms": 700 });
    assert_eq!(serde_json::to_value(&dto).unwrap(), want);
}

#[test]
fn blink_dto_json_is_stable() {
    let dto = BlinkDto {
        cycles: 3,
        duration_ms: 1500,
        group: "ceiling".into(),
        latency_ms: 450,
        off_ms: 0,
        on_ms: 0,
        restore: "ON",
    };
    let want = json!({
        "group": "ceiling",
        "cycles": 3,
        "on_ms": 0,
        "off_ms": 0,
        "latency_ms": 450,
        "duration_ms": 1500,
        "restore": "ON",
    });
    assert_eq!(serde_json::to_value(&dto).unwrap(), want);
}

#[test]
fn blink_plan_defaults_and_limits() {
    // Defaults: 3×, as fast as possible.
    assert_eq!(blink_plan(&BlinkParams::default()), (3, 0, 0));
    let bp = BlinkParams {
        cycles: Some(5),
        on_ms: Some(800),
        off_ms: Some(200),
        restore: None,
    };
    assert_eq!(blink_plan(&bp), (5, 800, 200));
    // Limits against abuse (cycles 1..=60, ms 0..=5000).
    let hi = BlinkParams {
        cycles: Some(9999),
        on_ms: Some(99999),
        off_ms: Some(0),
        restore: None,
    };
    assert_eq!(blink_plan(&hi), (60, 5000, 0));
}

#[test]
fn blink_end_is_only_logged_on_failure() {
    let db = db::open_in_memory();
    log_blink_end(&db, "routine", "ceiling", true);
    assert!(db::list_events(&db, 5, None, None).is_empty());
    log_blink_end(&db, "routine", "ceiling", false);
    let ev = db::list_events(&db, 5, None, None);
    assert_eq!(ev[0].result.as_deref(), Some("error"));
}
