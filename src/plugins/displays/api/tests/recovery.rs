//! Signal recovery after a source change, and the alert when it fails.

use std::time::Duration;

use axum::http::{Method, StatusCode};
use serde_json::{json, Value};

use super::configure;
use super::fake_mdc::{
    fake_mdc, fake_mdc_ctl, fake_mdc_hook, qm43c, FakeReply, Frames, Shared, NO_SIGNAL, SIGNAL_OK,
};
use crate::plugins::displays::{of, recovery::RecoveryTimes};
use crate::test_support::{far_from_busy, request, TestApp};

/// Short recovery times for tests.
fn fast(app: &TestApp, signal_wait_ms: u64) {
    of(&app.state).displays.set_times(RecoveryTimes {
        poll: Duration::from_millis(10),
        signal_wait: Duration::from_millis(signal_wait_ms),
        off_hold: Duration::from_millis(20),
        after_wait: Duration::from_millis(300),
        io: Duration::from_millis(500),
        power_on_limit: Duration::from_millis(2000),
        backoff_start: Duration::from_millis(20),
        backoff_max: Duration::from_millis(60),
        alert_poll: Duration::from_millis(50),
    });
}

/// Waits until no recovery is running for `id` (10 s at most).
pub(super) async fn recovery_done(app: &TestApp, id: &str) {
    for _ in 0..1000 {
        if !of(&app.state).displays.is_recovering(id) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("recovery for {id} did not finish");
}

async fn switch_source(app: &TestApp, value: &str) {
    let (s, b) = request(
        &app.router,
        Method::POST,
        "/api/v1/displays/m?actor=manual",
        Some(json!({"action":"source","value":value})),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
}

fn power_frames(frames: &Frames) -> Vec<Vec<u8>> {
    frames
        .lock()
        .iter()
        .filter(|f| f[1] == 0x11)
        .cloned()
        .collect()
}

async fn recovery_events(app: &TestApp) -> Vec<Value> {
    let (_, ev) = request(
        &app.router,
        Method::GET,
        "/api/v1/events?category=display",
        None,
    )
    .await;
    ev.as_array()
        .unwrap()
        .iter()
        .filter(|e| e["action"] == "signal-recovery")
        .cloned()
        .collect()
}

const POWER_OFF: [u8; 6] = [0xAA, 0x11, 0x00, 0x01, 0x00, 0x12];
const POWER_ON: [u8; 6] = [0xAA, 0x11, 0x00, 0x01, 0x01, 0x13];

#[tokio::test]
async fn signal_present_right_away_means_no_power_cycle() {
    let app = TestApp::new();
    fast(&app, 150);
    let (port, frames) = fake_mdc(qm43c(), vec![]);
    configure(
        &app,
        json!([{"id":"m","name":"M","host":"127.0.0.1","port":port}]),
    )
    .await;
    switch_source(&app, "hdmi1").await;
    recovery_done(&app, "m").await;
    assert_eq!(
        *frames.lock(),
        vec![
            vec![0xAA, 0x14, 0x00, 0x01, 0x21, 0x36],
            vec![0xAA, 0x0D, 0x00, 0x00, 0x0D],
        ]
    );
    let ev = recovery_events(&app).await;
    assert_eq!(ev.len(), 1);
    assert_eq!(
        (&ev[0]["result"], &ev[0]["actor"]),
        (&json!("ok"), &json!("automatic"))
    );
}

#[tokio::test]
async fn no_signal_then_one_power_cycle_restores_it() {
    let app = TestApp::new();
    fast(&app, 150);
    let mut gets = qm43c();
    gets.insert(0x0D, FakeReply::Ack(NO_SIGNAL.to_vec()));
    let (port, frames) = fake_mdc_hook(gets, vec![], |cmd, data, gets| {
        if cmd == 0x11 && data == [0x01] {
            gets.insert(0x0D, FakeReply::Ack(SIGNAL_OK.to_vec()));
        }
    });
    configure(
        &app,
        json!([{"id":"m","name":"M","host":"127.0.0.1","port":port}]),
    )
    .await;
    switch_source(&app, "dp1").await;
    recovery_done(&app, "m").await;
    assert_eq!(
        power_frames(&frames),
        vec![POWER_OFF.to_vec(), POWER_ON.to_vec()]
    );
    // Network standby was checked freshly before the cycle.
    assert!(frames.lock().contains(&vec![0xAA, 0xB5, 0x00, 0x00, 0xB5]));
    let ev = recovery_events(&app).await;
    assert_eq!(ev.len(), 1);
    assert_eq!(ev[0]["result"], "ok");
    assert_eq!(ev[0]["actor"], "automatic");
}

#[tokio::test]
async fn never_a_signal_means_exactly_one_cycle_and_no_loop() {
    let app = TestApp::new();
    fast(&app, 400);
    let mut gets = qm43c();
    gets.insert(0x0D, FakeReply::Ack(NO_SIGNAL.to_vec()));
    let (port, frames) = fake_mdc(gets, vec![]);
    configure(
        &app,
        json!([{"id":"m","name":"M","host":"127.0.0.1","port":port}]),
    )
    .await;
    switch_source(&app, "hdmi2").await;
    // During the recovery the status reports `recovering` and no signal.
    let (_, b) = request(&app.router, Method::GET, "/api/v1/displays", None).await;
    assert_eq!(b[0]["status"]["recovering"], true, "{b}");
    assert_eq!(b[0]["status"]["signal"], false, "{b}");
    recovery_done(&app, "m").await;
    assert_eq!(
        power_frames(&frames),
        vec![POWER_OFF.to_vec(), POWER_ON.to_vec()]
    );
    let ev = recovery_events(&app).await;
    assert_eq!(ev.len(), 1);
    assert_eq!(ev[0]["result"], "no-signal");
    // Nothing happens after that: no more frames.
    let n = frames.lock().len();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(frames.lock().len(), n);
    let (_, b) = request(&app.router, Method::GET, "/api/v1/displays", None).await;
    assert_eq!(b[0]["status"]["recovering"], false);
}

#[tokio::test]
async fn without_network_standby_no_cycle_is_attempted() {
    let app = TestApp::new();
    fast(&app, 100);
    let mut gets = qm43c();
    gets.insert(0x0D, FakeReply::Ack(NO_SIGNAL.to_vec()));
    gets.insert(0xB5, FakeReply::Ack(vec![0x00]));
    let (port, frames) = fake_mdc(gets, vec![]);
    configure(
        &app,
        json!([{"id":"m","name":"M","host":"127.0.0.1","port":port}]),
    )
    .await;
    switch_source(&app, "hdmi1").await;
    recovery_done(&app, "m").await;
    assert!(power_frames(&frames).is_empty());
    let ev = recovery_events(&app).await;
    assert_eq!(ev.len(), 1);
    assert_eq!(ev[0]["result"], "skipped-no-network-standby");
}

#[tokio::test]
async fn second_source_command_replaces_running_recovery() {
    let app = TestApp::new();
    fast(&app, 200);
    let mut gets = qm43c();
    gets.insert(0x0D, FakeReply::Ack(NO_SIGNAL.to_vec()));
    let (port, frames) = fake_mdc(gets, vec![]);
    configure(
        &app,
        json!([{"id":"m","name":"M","host":"127.0.0.1","port":port}]),
    )
    .await;
    switch_source(&app, "hdmi1").await;
    tokio::time::sleep(Duration::from_millis(30)).await;
    switch_source(&app, "dp1").await;
    recovery_done(&app, "m").await;
    // Wait a little in case the replaced recovery still does something.
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(
        power_frames(&frames),
        vec![POWER_OFF.to_vec(), POWER_ON.to_vec()]
    );
    let ev = recovery_events(&app).await;
    assert_eq!(ev.len(), 1, "{ev:?}");
    assert_eq!(ev[0]["result"], "no-signal");
}

#[test]
fn signal_comes_from_error_status_byte_3() {
    use crate::plugins::displays::mdc::signal_from;
    assert_eq!(signal_from(&SIGNAL_OK), Some(true));
    assert_eq!(signal_from(&NO_SIGNAL), Some(false));
    assert_eq!(signal_from(&[0x00, 0x00, 0x02]), None);
}

/// Turning off makes the fake unreachable for `down_ms`; a confirmed "on" brings the signal
/// back (as on a QM55C).
fn cycling_fake(down_ms: Option<u64>) -> (u16, Frames, Shared) {
    let mut gets = qm43c();
    gets.insert(0x0D, FakeReply::Ack(NO_SIGNAL.to_vec()));
    fake_mdc_ctl(gets, vec![], move |cmd, data, st| {
        if cmd == 0x11 && data == [0x00] {
            let far = std::time::Instant::now() + Duration::from_secs(3600);
            st.down_until = Some(match down_ms {
                Some(ms) => std::time::Instant::now() + Duration::from_millis(ms),
                None => far,
            });
        }
        if cmd == 0x11 && data == [0x01] {
            st.gets.insert(0x0D, FakeReply::Ack(SIGNAL_OK.to_vec()));
        }
    })
}

fn count(frames: &Frames, f: &[u8]) -> usize {
    frames.lock().iter().filter(|x| x.as_slice() == f).count()
}

#[tokio::test]
async fn power_on_is_retried_past_the_signal_window_until_confirmed() {
    let app = TestApp::new();
    fast(&app, 100);
    // Unreachable for longer than after_wait (300 ms): power-on must still be retried,
    // otherwise the display would stay off.
    let (port, frames, _) = cycling_fake(Some(500));
    configure(
        &app,
        json!([{"id":"m","name":"M","host":"127.0.0.1","port":port}]),
    )
    .await;
    switch_source(&app, "hdmi1").await;
    recovery_done(&app, "m").await;
    assert_eq!(count(&frames, &POWER_OFF), 1);
    assert!(
        count(&frames, &POWER_ON) >= 2,
        "{:?}",
        power_frames(&frames)
    );
    let ev = recovery_events(&app).await;
    assert_eq!(ev.len(), 1);
    assert_eq!(ev[0]["result"], "ok", "{ev:?}");
    let (_, b) = request(&app.router, Method::GET, "/api/v1/displays", None).await;
    assert_eq!(b[0]["alert"], Value::Null);
}

#[tokio::test]
async fn power_on_gives_up_after_limit_with_error_and_alert() {
    let app = TestApp::new();
    fast(&app, 100);
    let mut tm = of(&app.state).displays.times();
    tm.power_on_limit = Duration::from_millis(300);
    of(&app.state).displays.set_times(tm);
    let (port, frames, fake) = cycling_fake(None);
    configure(
        &app,
        json!([{"id":"m","name":"Left","host":"127.0.0.1","port":port}]),
    )
    .await;
    switch_source(&app, "dp1").await;
    recovery_done(&app, "m").await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(count(&frames, &POWER_OFF), 1, "no second cycle");
    assert!(count(&frames, &POWER_ON) >= 2);
    let ev = recovery_events(&app).await;
    assert_eq!(ev.len(), 1);
    assert_eq!(ev[0]["result"], "power-on-failed");
    // The alert stays visible, in the list and in the lightweight alerts endpoint.
    let (_, b) = request(&app.router, Method::GET, "/api/v1/displays", None).await;
    assert_eq!(b[0]["alert"], "off-after-recovery", "{b}");
    let (s, a) = request(&app.router, Method::GET, "/api/v1/displays/alerts", None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(
        a,
        json!([{"id":"m","name":"Left","alert":"off-after-recovery"}])
    );

    // The display is reachable again but still off: GET keeps the alert …
    {
        let mut st = fake.lock();
        st.down_until = None;
        st.gets.insert(
            0x00,
            FakeReply::Ack(vec![0x00, 0x14, 0x00, 0x25, 0x10, 0x00, 0x00]),
        );
    }
    let (_, b) = request(&app.router, Method::GET, "/api/v1/displays", None).await;
    assert_eq!(b[0]["alert"], "off-after-recovery");
    // … and a successful power command clears it.
    let (s, _) = request(
        &app.router,
        Method::POST,
        "/api/v1/displays/m",
        Some(json!({"action":"power","value":true})),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let (_, b) = request(&app.router, Method::GET, "/api/v1/displays", None).await;
    assert_eq!(b[0]["alert"], Value::Null);
    let (_, a) = request(&app.router, Method::GET, "/api/v1/displays/alerts", None).await;
    assert_eq!(a, json!([]));
}

/// A restart while the display is off in the power cycle would leave it off.
#[tokio::test]
async fn a_restart_waits_until_the_display_is_on_again() {
    let app = TestApp::new();
    far_from_busy(&app.state);
    fast(&app, 50);
    let busy = || app.state.plugins.busy_until(&app.state, 0);
    let (port, frames, _) = cycling_fake(Some(300));
    configure(
        &app,
        json!([{"id":"m","name":"M","host":"127.0.0.1","port":port}]),
    )
    .await;
    switch_source(&app, "hdmi1").await;
    assert_eq!(busy(), None, "still on");
    while count(&frames, &POWER_OFF) == 0 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let why = busy().expect("off");
    assert!(why.contains("display"), "{why}");
    recovery_done(&app, "m").await;
    assert!(count(&frames, &POWER_ON) >= 1);
    assert_eq!(busy(), None);

    // Given up: waiting any longer would not help.
    let mut tm = of(&app.state).displays.times();
    tm.power_on_limit = Duration::from_millis(100);
    of(&app.state).displays.set_times(tm);
    let (port, frames, _) = cycling_fake(None);
    configure(
        &app,
        json!([{"id":"n","name":"N","host":"127.0.0.1","port":port}]),
    )
    .await;
    let body = json!({"action":"source","value":"dp1"});
    request(&app.router, Method::POST, "/api/v1/displays/n", Some(body)).await;
    recovery_done(&app, "n").await;
    assert_eq!(count(&frames, &POWER_OFF), 1);
    assert_eq!(busy(), None);
}

/// The user turns the display off: it must not come back on, neither before nor during the
/// power cycle.
#[tokio::test]
async fn user_power_off_ends_the_recovery() {
    for during_cycle in [false, true] {
        let app = TestApp::new();
        fast(&app, 100);
        let mut tm = of(&app.state).displays.times();
        tm.off_hold = Duration::from_millis(300);
        of(&app.state).displays.set_times(tm);
        let mut gets = qm43c();
        gets.insert(0x0D, FakeReply::Ack(NO_SIGNAL.to_vec()));
        let (port, frames) = fake_mdc(gets, vec![]);
        configure(
            &app,
            json!([{"id":"m","name":"M","host":"127.0.0.1","port":port}]),
        )
        .await;
        switch_source(&app, "hdmi1").await;
        while during_cycle && count(&frames, &POWER_OFF) == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let (s, _) = request(
            &app.router,
            Method::POST,
            "/api/v1/displays/m",
            Some(json!({"action":"power","value":false})),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        tokio::time::sleep(Duration::from_millis(700)).await;
        assert_eq!(count(&frames, &POWER_ON), 0, "during cycle: {during_cycle}");
        assert!(!of(&app.state).displays.is_recovering("m"));
    }
}

/// Another source while the display is off in the power cycle: that recovery ends long before the
/// first one, which still has to switch the display on again.
#[tokio::test]
async fn a_source_change_during_the_power_cycle_does_not_leave_it_off() {
    for unreachable in [false, true] {
        let app = TestApp::new();
        fast(&app, 100);
        let mut tm = of(&app.state).displays.times();
        tm.off_hold = Duration::from_millis(400);
        of(&app.state).displays.set_times(tm);
        let (port, frames, fake) = cycling_fake(Some(0));
        configure(
            &app,
            json!([{"id":"m","name":"M","host":"127.0.0.1","port":port}]),
        )
        .await;
        switch_source(&app, "hdmi1").await;
        while count(&frames, &POWER_OFF) == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        switch_source(&app, "dp1").await;
        {
            let mut st = fake.lock();
            if unreachable {
                let back = std::time::Instant::now() + Duration::from_millis(700);
                st.down_until = Some(back);
            } else {
                st.gets.insert(0x0D, FakeReply::Ack(SIGNAL_OK.to_vec()));
            }
        }
        recovery_done(&app, "m").await;
        for _ in 0..300 {
            tokio::time::sleep(Duration::from_millis(10)).await;
            if !of(&app.state).displays.is_dark() {
                break;
            }
        }
        assert!(fake.lock().down_until.unwrap() < std::time::Instant::now());
        let least = if unreachable { 2 } else { 1 };
        assert!(count(&frames, &POWER_ON) >= least, "{unreachable}");
        assert_eq!(count(&frames, &POWER_OFF), 1);
    }
}

/// The display goes off, but its answer gets lost.
#[tokio::test]
async fn an_unconfirmed_power_off_is_followed_by_power_on() {
    let app = TestApp::new();
    fast(&app, 50);
    let mut gets = qm43c();
    gets.insert(0x0D, FakeReply::Ack(NO_SIGNAL.to_vec()));
    let (port, frames, _) = fake_mdc_ctl(gets, vec![], |cmd, data, st| {
        st.lose_answer = cmd == 0x11 && data == [0x00];
    });
    configure(
        &app,
        json!([{"id":"m","name":"M","host":"127.0.0.1","port":port}]),
    )
    .await;
    switch_source(&app, "hdmi1").await;
    recovery_done(&app, "m").await;
    assert_eq!(
        power_frames(&frames),
        vec![POWER_OFF.to_vec(), POWER_ON.to_vec()]
    );
}

/// The page is closed while the display still switches.
#[tokio::test]
async fn a_source_change_is_watched_even_if_nobody_waits_for_it() {
    let app = TestApp::new();
    fast(&app, 50);
    let (port, _) = fake_mdc_hook(qm43c(), vec![], |_, _, _| {
        std::thread::sleep(Duration::from_millis(300));
    });
    configure(
        &app,
        json!([{"id":"m","name":"M","host":"127.0.0.1","port":port}]),
    )
    .await;
    let asked = switch_source(&app, "hdmi1");
    let closed = tokio::time::timeout(Duration::from_millis(100), asked).await;
    assert!(closed.is_err());
    for _ in 0..200 {
        tokio::time::sleep(Duration::from_millis(10)).await;
        if !recovery_events(&app).await.is_empty() {
            break;
        }
    }
    assert_eq!(recovery_events(&app).await[0]["result"], "ok");
}

/// Turned on again by remote control: the alert on the wall displays clears by itself.
#[tokio::test]
async fn alert_clears_without_anyone_opening_the_devices_page() {
    let app = TestApp::new();
    fast(&app, 50);
    let mut tm = of(&app.state).displays.times();
    tm.power_on_limit = Duration::from_millis(100);
    of(&app.state).displays.set_times(tm);
    let (port, _, fake) = cycling_fake(None);
    configure(
        &app,
        json!([{"id":"m","name":"M","host":"127.0.0.1","port":port}]),
    )
    .await;
    switch_source(&app, "dp1").await;
    recovery_done(&app, "m").await;
    let alerts = || request(&app.router, Method::GET, "/api/v1/displays/alerts", None);
    assert_eq!(alerts().await.1.as_array().unwrap().len(), 1);
    fake.lock().down_until = None;
    for _ in 0..100 {
        if alerts().await.1 == json!([]) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("alert stays although the display is on");
}
