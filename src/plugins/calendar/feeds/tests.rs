use axum::http::Method;
use axum::routing::get;
use chrono::TimeDelta;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::Arc;

use super::*;
use crate::env_config::EnvConfig;
use crate::plugins::calendar::accounts::Accounts;
use crate::plugins::calendar::{of, Calendar};
use crate::test_support::{owner_router, request, test_state};

const PATH: &str = "/api/v1/profile/connections";

/// Only 127.0.0.1 counts as public, otherwise like [`link::PUBLIC`].
const LOCAL: link::Guard = link::tests::TEST;

fn ics(title: &str, days: i64) -> String {
    let day = (Utc::now() + TimeDelta::days(days)).format("%Y%m%d");
    format!("BEGIN:VCALENDAR\r\nX-WR-CALNAME:{title} calendar\r\nBEGIN:VEVENT\r\nUID:{title}\r\nSUMMARY:{title}\r\nDTSTART:{day}T120000Z\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n")
}

fn shown(state: &Ctx) -> Option<Vec<String>> {
    let cal = state.calendar.now.read();
    let list = cal.upcoming(Utc::now(), chrono_tz::UTC)?;
    Some(list.into_iter().map(|a| a.summary).collect())
}

fn view(state: &Ctx) -> Value {
    json!(connections(&state.calendar.now.read()))
}

/// Polls every connection once.
pub(crate) async fn poll_all(state: &Ctx) {
    let keys: Vec<String> = {
        let cal = state.calendar.now.read();
        cal.feeds.iter().map(|f| f.account.id.clone()).collect()
    };
    for key in keys {
        poll(state, &key).await;
    }
}

/// A connected link with one event, `title`.
pub(crate) fn connected(state: &Ctx, title: &str) {
    let url = format!("https://h/{title}");
    let accounts = &state.calendar.accounts;
    let id = accounts.add(Provider::Other, title.into(), Access::Link { url });
    let mut events = Vec::new();
    let now = Utc::now();
    parse_ics(&ics(title, 1), chrono_tz::UTC, now, &mut events).unwrap();
    let round = Round {
        parts: Some(vec![(String::new(), Some(events))]),
        ..Round::default()
    };
    changed(state, &id.unwrap(), |f| f.apply(round, now));
}

#[tokio::test]
async fn a_failing_source_keeps_its_events_and_the_others_carry_on() {
    static DOWN: AtomicBool = AtomicBool::new(false);
    let app = axum::Router::new()
        .route(
            "/a",
            get(|| async {
                match DOWN.load(SeqCst) {
                    true => Err(axum::http::StatusCode::NOT_FOUND),
                    false => Ok(ics("Old", 1)),
                }
            }),
        )
        .route(
            "/b",
            get(|| async { ics(if DOWN.load(SeqCst) { "New" } else { "Two" }, 2) }),
        );
    let port = link::tests::serve(app).await;
    let url = |p: &str| format!("http://127.0.0.1:{port}/{p}");
    let state = of(&test_state().0);
    assert_eq!(shown(&state), None, "nothing read yet");
    let links = [url("a"), url("b")];
    let ids = links.clone().map(|url| {
        let link = Access::Link { url };
        let accounts = &state.calendar.accounts;
        accounts.add(Provider::Other, String::new(), link).unwrap()
    });
    sync(&state);
    assert_eq!(shown(&state), None, "nothing loaded yet");
    // [`poll`] would refuse the test server: it is on this device.
    let poll = |i: usize| {
        let (state, id, url) = (state.clone(), ids[i].clone(), links[i].clone());
        async move {
            let now = Utc::now();
            let round = link_round(&state, &url, LOCAL, now).await;
            let error = round.error;
            changed(&state, &id, |f| f.apply(round, now));
            error
        }
    };
    for i in [0, 1] {
        assert_eq!(poll(i).await, None);
    }
    assert_eq!(shown(&state).unwrap(), ["Old", "Two"]);
    assert!(state.calendar.now.read().failing_for().is_none());

    DOWN.store(true, SeqCst);
    assert_eq!(poll(0).await, Some(Error::Gone));
    assert_eq!(poll(1).await, None);
    assert_eq!(shown(&state).unwrap(), ["Old", "New"]);
    assert!(state.calendar.now.read().failing_for().is_some());
    let v = view(&state);
    assert_eq!(v[0]["problem"], "calendar_link_gone");
    assert!(v[0]["last_sync"].is_i64());
    assert_eq!(
        (&v[0]["id"], &v[0]["kind"]),
        (&json!(ids[0]), &json!("link"))
    );
    assert_eq!(
        (&v[1]["name"], &v[1]["problem"]),
        (&json!("New calendar"), &Value::Null)
    );
    assert!(
        !v.to_string().contains(&port.to_string()),
        "never the link: {v}"
    );

    DOWN.store(false, SeqCst);
    assert_eq!(poll(0).await, None);
    assert_eq!(view(&state)[0]["problem"], Value::Null);
    // Disconnected: gone, while the other one keeps its state.
    remove(&state, &ids[0]).unwrap();
    assert_eq!(shown(&state).unwrap(), ["New"]);
    remove(&state, &ids[1]).unwrap();
    assert_eq!(
        shown(&state).unwrap(),
        Vec::<String>::new(),
        "empty, not unknown"
    );
}

#[tokio::test]
async fn an_unreadable_accounts_file_keeps_its_calendars() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("calendar-accounts.json");
    let accounts = Accounts::new(&EnvConfig::default(), Some(file.clone()));
    let state = Ctx {
        core: test_state().0,
        calendar: Arc::new(Calendar::with_accounts(accounts)),
    };
    connected(&state, "Dentist");
    std::fs::write(&file, "{").unwrap();
    sync(&state);
    assert_eq!(shown(&state).unwrap(), ["Dentist"]);
    std::fs::remove_file(&file).unwrap();
    sync(&state);
    assert_eq!(shown(&state).unwrap(), Vec::<String>::new());
}

/// curl would otherwise expand `[1-3]` and `{a,b}` into several requests.
#[tokio::test]
async fn redirect_does_not_multiply_requests() {
    static HITS: AtomicUsize = AtomicUsize::new(0);
    let app = axum::Router::new()
        .route(
            "/a",
            get(|| async { (StatusCode::FOUND, [("location", "/b?n=[1-3]&m={a,b}")]) }),
        )
        .route(
            "/b",
            get(|| async {
                HITS.fetch_add(1, SeqCst);
                ics("Target", 1)
            }),
        );
    let port = link::tests::serve(app).await;
    let state = of(&test_state().0);
    let url = format!("http://127.0.0.1:{port}/a");
    let done = store_link(&state, Provider::Other, url, LOCAL, || Ok(())).await;
    assert_eq!(HITS.load(SeqCst), 1);
    done.unwrap();
    assert_eq!(shown(&state).unwrap(), ["Target"]);
}

/// The content behind a connected link turns malicious. The test has a single thread: if the
/// computation ran on it, `ticks` would not advance.
#[tokio::test]
async fn huge_recurrence_stops_only_its_own_calendar() {
    static BAD: AtomicBool = AtomicBool::new(false);
    let body = || async {
        let rule = "\r\nRRULE:FREQ=SECONDLY\r\nEND:VEVENT";
        match BAD.load(SeqCst) {
            true => ics("Old", -20_000).replacen("\r\nEND:VEVENT", rule, 1),
            false => ics("Old", 1),
        }
    };
    let port = link::tests::serve(axum::Router::new().route("/a", get(body))).await;
    let state = of(&test_state().0);
    let add = |p: &str| {
        let url = format!("http://127.0.0.1:{port}/a{p}");
        store_link(&state, Provider::Other, url, LOCAL, || Ok(()))
    };
    add("").await.unwrap();

    BAD.store(true, SeqCst);
    let mut ticks = 0;
    let mut every = tokio::time::interval(Duration::from_millis(50));
    let mut adding = std::pin::pin!(add("?2"));
    let e = loop {
        tokio::select! {
            r = &mut adding => break r.unwrap_err(),
            _ = every.tick() => ticks += 1,
        }
    };
    assert!(ticks > 40, "{ticks}");
    assert_eq!(e.status(), 400);
    assert_eq!(view(&state).as_array().unwrap().len(), 1);

    let id = view(&state)[0]["id"].as_str().unwrap().to_string();
    let at = Utc::now();
    let url = format!("http://127.0.0.1:{port}/a");
    let round = link_round(&state, &url, LOCAL, at).await;
    state.calendar.now.write().feeds[0].apply(round, at);
    assert_eq!(view(&state)[0]["problem"], "calendar_too_complex");
    assert_eq!(shown(&state).unwrap(), ["Old"], "the last state stays");
    remove(&state, &id).unwrap();
    assert_eq!(shown(&state).unwrap(), Vec::<String>::new());
}

#[tokio::test]
async fn a_panic_affects_only_its_own_connection() {
    let round = aside(|| panic!("test")).await;
    assert_eq!(round.error, Some(Error::Unreadable));
    assert_eq!(aside(|| Ok(Round::default())).await.error, None);

    let state = of(&test_state().0);
    connected(&state, "Old");
    connected(&state, "Good");
    // Both are due immediately.
    for f in &mut state.calendar.now.write().feeds {
        f.last_sync = None;
    }
    let bad = view(&state)[0]["id"].as_str().unwrap().to_string();
    let good = Arc::new(tokio::sync::Notify::new());
    let work = tokio::spawn({
        let (state, good) = (state.clone(), good.clone());
        async move {
            let poll = |state: Ctx, key: String| {
                let (panics, good) = (key == bad, good.clone());
                async move {
                    assert!(!panics, "test");
                    // Finishes only after the panic: the fetch must survive it.
                    while view(&state)[0]["problem"].is_null() {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                    good.notify_one();
                    None
                }
            };
            run_with(&state, poll).await;
        }
    });
    let waited = tokio::time::timeout(Duration::from_secs(5), good.notified()).await;
    waited.expect("the other calendar carries on");
    assert!(!work.is_finished());
    let v = view(&state);
    assert_eq!(v[0]["problem"], "calendar_unreadable");
    assert_eq!(v[1]["problem"], Value::Null);
    assert_eq!(shown(&state).unwrap(), ["Old", "Good"]);
    work.abort();
}

#[tokio::test]
async fn add_and_disconnect_a_link() {
    let app = axum::Router::new()
        .route("/secret.ics", get(|| async { ics("Doctor", 1) }))
        .route("/page", get(|| async { "<html>" }));
    let port = link::tests::serve(app).await;
    let url = |p: &str| format!("http://127.0.0.1:{port}/{p}");
    let state = of(&test_state().0);
    let router = owner_router(&state.core);
    let add = |p: &str| store_link(&state, Provider::Apple, url(p), LOCAL, || Ok(()));
    let e = add("page").await.unwrap_err();
    assert_eq!(e.status(), 400);
    // Signed out or reset while loading.
    let gone = || Err(AppError::NotFound(String::new()));
    let late = store_link(&state, Provider::Apple, url("secret.ics"), LOCAL, gone);
    assert!(late.await.is_err());
    assert!(state.calendar.accounts.all().unwrap().is_empty());
    add("secret.ics").await.unwrap();
    assert_eq!(shown(&state).unwrap(), ["Doctor"], "available immediately");
    assert!(matches!(
        add("secret.ics").await,
        Err(AppError::Coded {
            code: "calendar_known",
            ..
        })
    ));

    let (status, body) = request(&router, Method::GET, PATH, None).await;
    assert_eq!(status, 200);
    assert_eq!(body["outlook"], false, "no connecting without an app id");
    let c = &body["connections"][0];
    assert_eq!(
        (&c["provider"], &c["kind"]),
        (&json!("apple"), &json!("link"))
    );
    assert_eq!(
        (&c["name"], &c["calendars"]),
        (&json!("Doctor calendar"), &json!([]))
    );
    assert!(!body.to_string().contains("secret"), "{body}");

    let one = format!("{PATH}/{}", c["id"].as_str().unwrap());
    let select = Some(json!({"off": []}));
    assert_eq!(request(&router, Method::PUT, &one, select).await.0, 503);
    assert_eq!(request(&router, Method::DELETE, &one, None).await.0, 200);
    assert_eq!(shown(&state).unwrap(), Vec::<String>::new());
    assert!(state.calendar.accounts.all().unwrap().is_empty());
    assert_eq!(request(&router, Method::DELETE, &one, None).await.0, 404);
}

#[tokio::test]
async fn api_rejects_and_reveals_nothing() {
    let state = of(&test_state().0);
    let router = owner_router(&state.core);
    for url in [
        "http://example.com/a",
        "https://127.0.0.1/secret",
        "https://10.0.0.1/secret",
        "x",
    ] {
        let body = Some(json!({"provider": "other", "url": url}));
        let (status, body) = request(&router, Method::POST, PATH, body).await;
        assert_eq!(status, 400, "{url}");
        assert!(!body.to_string().contains("secret"));
    }
    let body = Some(json!({"provider": "foreign", "url": "https://h/a"}));
    assert_eq!(request(&router, Method::POST, PATH, body).await.0, 400);
    let outlook = "/api/v1/profile/outlook";
    assert_eq!(
        request(&router, Method::GET, outlook, None).await,
        (200.try_into().unwrap(), Value::Null)
    );
    assert_eq!(
        request(&router, Method::POST, outlook, Some(json!({})))
            .await
            .0,
        404
    );
}

/// The loop fetches new connections immediately, drops disconnected ones and starts each source
/// on its own.
#[tokio::test]
async fn loop_runs_separately_for_each_connection() {
    let app = axum::Router::new().route(
        "/hangs",
        get(|| async {
            tokio::time::sleep(Duration::from_secs(60)).await;
            ""
        }),
    );
    let port = link::tests::serve(app).await;
    let state = of(&test_state().0);
    let accounts = &state.calendar.accounts;
    let link = |p: &str| Access::Link {
        url: format!("https://127.0.0.1:{port}/{p}"),
    };
    accounts
        .add(Provider::Other, "A".into(), link("hangs"))
        .unwrap();
    let work = {
        let state = state.clone();
        tokio::spawn(async move { run(&state).await })
    };
    let until = |what: &'static str, ok: Box<dyn Fn() -> bool + Send>| async move {
        for _ in 0..200 {
            if ok() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("{what}");
    };
    let problems = |n: usize| {
        let state = state.clone();
        Box::new(move || {
            let v = view(&state);
            v.as_array()
                .unwrap()
                .iter()
                .filter(|c| !c["problem"].is_null())
                .count()
                == n
        })
    };
    until("home network rejected", problems(1)).await;
    accounts
        .add(Provider::Other, "B".into(), link("b"))
        .unwrap();
    accounts.wake.notify_one();
    until("new connection immediately", problems(2)).await;
    work.abort();
}

#[test]
fn wait_times() {
    let mut p = Plan {
        at: tokio::time::Instant::now(),
        generation: 0,
        backoff: Backoff::new(RETRY_MIN, RETRY_MAX),
    };
    let mut wait = |e| {
        p.done(e, EVERY);
        p.at.saturating_duration_since(tokio::time::Instant::now())
            .as_secs_f64()
            .round() as u64
    };
    assert_eq!(wait(Some(Error::Gone)), 20);
    assert_eq!(wait(Some(Error::Busy(Some(Duration::from_secs(300))))), 300);
    assert_eq!(wait(Some(Error::Busy(Some(Duration::MAX)))), 3600);
    for _ in 0..5 {
        wait(Some(Error::Gone));
    }
    assert_eq!(wait(Some(Error::Gone)), 900);
    assert_eq!(wait(Some(Error::Offline)), 60);
    assert_eq!(wait(None), 60);
    assert_eq!(wait(Some(Error::Gone)), 20);

    let mut heavy = |e| {
        p.done(e, HEAVY_EVERY);
        let left = p.at.saturating_duration_since(tokio::time::Instant::now());
        left.as_secs_f64().round() as u64
    };
    assert_eq!(heavy(None), 900);
    assert_eq!(heavy(Some(Error::TooComplex)), 900);
    assert_eq!(heavy(None), 900);
    // Nothing was computed here.
    assert_eq!(heavy(Some(Error::Gone)), 20);
}

/// A calendar that takes long to compute is polled less often until it is fast again. Waiting
/// for other calendars does not count.
#[tokio::test]
async fn heavy_calendars_are_polled_less_often() {
    let work = |ms: u64| {
        aside(move || {
            std::thread::sleep(Duration::from_millis(ms));
            Ok(Round::default())
        })
    };
    let mut feed = Feed::new(Account::link("x"));
    let mut every = |r: Round| {
        feed.apply(r, Utc::now());
        feed.every()
    };
    let (a, b, c) = tokio::join!(work(600), work(600), work(600));
    for r in [a, b, c] {
        assert_eq!(every(r), EVERY);
    }
    assert_eq!(every(work(1100).await), HEAVY_EVERY);
    assert_eq!(
        every(Error::Offline.into()),
        HEAVY_EVERY,
        "nothing computed"
    );
    assert_eq!(every(work(0).await), EVERY);
    let failed = aside(|| {
        std::thread::sleep(Duration::from_millis(1100));
        Err(Error::TooComplex)
    });
    assert_eq!(every(failed.await), HEAVY_EVERY);
}

/// Ten minutes of operation: the light one every minute, the heavy one only once.
#[tokio::test(start_paused = true)]
async fn loop_keeps_the_interval_of_heavy_calendars() {
    let state = of(&test_state().0);
    connected(&state, "Heavy");
    connected(&state, "Light");
    let heavy = view(&state)[0]["id"].as_str().unwrap().to_string();
    // Both are due immediately.
    for f in &mut state.calendar.now.write().feeds {
        f.last_sync = None;
    }
    let polls = [AtomicUsize::new(0), AtomicUsize::new(0)];
    let poll = |state: Ctx, key: String| {
        let is_heavy = key == heavy;
        polls[usize::from(is_heavy)].fetch_add(1, SeqCst);
        async move {
            changed_nothing(
                &state,
                &key,
                Duration::from_secs(if is_heavy { 2 } else { 0 }),
            );
            None
        }
    };
    let ten = Duration::from_secs(10 * 60 + 30);
    let _ = tokio::time::timeout(ten, run_with(&state, poll)).await;
    let [light, heavy] = polls.map(|n| n.into_inner());
    assert_eq!((light, heavy), (11, 1));
}

/// A fetch without new events whose computation took `took`.
fn changed_nothing(state: &Ctx, key: &str, took: Duration) {
    let mut cal = state.calendar.now.write();
    let feed = cal.feeds.iter_mut().find(|f| f.account.id == key);
    let round = Round {
        took: Some(took),
        ..Round::default()
    };
    feed.unwrap().apply(round, Utc::now());
}

/// Many calendars: new ones first, then in turn, and two failures end the pass.
#[tokio::test]
async fn many_calendars_take_turns() {
    let grant = Grant {
        sub: String::new(),
        client_id: String::new(),
        refresh_token: String::new(),
        saved: 0,
        off: vec!["0".into()],
    };
    let list: Vec<Listed> = (0..80)
        .map(|i| Listed {
            id: i.to_string(),
            name: String::new(),
            color: None,
            primary: false,
        })
        .collect();
    let mut feed = Feed::new(Account::link("x"));
    let mut round = async |bad: &[&str]| {
        let list = async { Ok((None, list.clone())) };
        let load = |id: String| {
            let down = bad.contains(&id.as_str());
            async move {
                match down {
                    true => Err(Error::Offline),
                    false => Ok(Vec::new()),
                }
            }
        };
        let r = feed.known().round(&grant, list, load).await;
        let (tried, error) = (r.tried.clone(), r.error);
        feed.apply(r, Utc::now());
        (tried, error)
    };
    let ids = |r: std::ops::Range<i32>| r.map(|i| i.to_string()).collect::<Vec<_>>();
    assert_eq!(round(&[]).await, (ids(1..51), None));
    assert_eq!(round(&[]).await, (ids(51..80), None));
    assert_eq!(round(&["2", "4"]).await, (ids(1..5), None), "two failures");
    assert_eq!(round(&[]).await, (ids(5..15), None));
    assert_eq!(
        round(&["15", "16"]).await,
        (ids(15..17), Some(Error::Offline))
    );
    assert_eq!(
        round(&[]).await.0,
        ids(17..27),
        "the hanging ones wait at the back"
    );
}

/// At most [`KEEP`] events of a link stay in memory. The display is the same as with all of
/// them, even when events are duplicated, masked or present in two calendars.
#[test]
fn large_calendar_uses_little_memory_and_shows_the_same() {
    let now = Utc::now();
    let hour = |h: i64| (now + TimeDelta::hours(h)).format("%Y%m%dT%H0000Z");
    // (id, title, start in hours)
    let file = |list: &[(String, String, i64)]| {
        let event = |(uid, title, h): &(String, String, i64)| {
            let (from, to) = (hour(*h), hour(h + 1));
            format!("BEGIN:VEVENT\r\nUID:{uid}\r\nSUMMARY:{title}\r\nDTSTART:{from}\r\nDTEND:{to}\r\nEND:VEVENT\r\n")
        };
        list.iter().map(event).collect::<String>()
    };
    let one = |uid: &str, title: &str, h| (uid.to_string(), title.to_string(), h);
    let mut a: Vec<_> = (1..400)
        .rev()
        .map(|i| one(&format!("a{i}"), &format!("A{i}"), i))
        .collect();
    // The same event many times, masked at first and with its title last.
    a.extend((0..80).map(|_| one("often", BUSY, 1)));
    a.push(one("often", "Often", 1));
    let mut b: Vec<_> = (1..100).map(|i| one(&format!("a{i}"), BUSY, i)).collect();
    b.extend((1..100).map(|i| one("", &format!("B{i}"), i * 2)));

    let (mut all, mut few) = (Now::default(), Now::default());
    for text in [file(&a), file(&b)] {
        let mut events = Vec::new();
        parse_ics(&text, chrono_tz::UTC, now, &mut events).unwrap();
        assert!(events.len() > KEEP);
        let every = Round {
            parts: Some(vec![(String::new(), Some(events))]),
            ..Round::default()
        };
        let round = ics_round(&text, chrono_tz::UTC, now).unwrap();
        for (cal, round) in [(&mut all, every), (&mut few, round)] {
            let mut feed = Feed::new(Account::link("x"));
            feed.apply(round, now);
            cal.feeds.push(feed);
        }
    }
    for f in &few.feeds {
        assert_eq!(f.events().count(), KEEP);
    }
    // Still true hours later without a new fetch.
    for h in 0..20 {
        let at = |c: &Now| -> Vec<(String, String)> {
            let list = c.upcoming(now + TimeDelta::hours(h), chrono_tz::UTC);
            let list = list.unwrap().into_iter();
            list.map(|a| (a.summary, a.time_label)).collect()
        };
        assert_eq!(at(&all).len(), 6);
        assert_eq!(at(&few), at(&all), "after {h} h");
    }
    let first = few.upcoming(now, chrono_tz::UTC).unwrap();
    assert!(first.iter().any(|a| a.summary == "Often"));
}

#[tokio::test]
async fn appointments_are_unknown_not_empty_before_the_first_load() {
    use axum::http::StatusCode;
    let state = of(&test_state().0);
    let router = owner_router(&state.core);
    let get = || request(&router, Method::GET, "/api/appointments", None);
    assert_eq!(get().await.0, StatusCode::SERVICE_UNAVAILABLE);
    state.calendar.now.write().loaded(Vec::new());
    assert_eq!(get().await, (StatusCode::OK, json!([])));
}

/// The connections of the previous owner are personal, whether the plugin is on or off.
#[test]
fn a_plugin_that_is_off_forgets_the_owner_too() {
    let (mut state, _rx) = test_state();
    crate::db::kv_set(&state.db, "plugins", r#"{"calendar":false}"#);
    let plugins = crate::plugins::Plugins::new(
        crate::plugins::all(),
        &state.db,
        &crate::test_support::tools(),
    );
    assert_eq!(plugins.off(), "calendar");
    Arc::get_mut(&mut state).unwrap().plugins = plugins;
    let calendar = of(&state);
    connected(&calendar, "Dentist");
    for _ in 0..2 {
        state.plugins.forget_owner(&state).unwrap();
        assert!(calendar.calendar.accounts.all().unwrap().is_empty());
        assert_eq!(view(&calendar), json!([]));
    }
}
