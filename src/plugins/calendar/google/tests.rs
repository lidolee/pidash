//! Complete passes against made-up responses in the shape of the Calendar API v3.

use std::sync::Arc;

use axum::http::Method;
use chrono::{TimeDelta, TimeZone};
use serde_json::{json, Value};

use super::*;
use crate::google::tests::{Fake, CLIENT_ID, REFRESH, SUB};
use crate::plugins::calendar::feeds::{connections, poll_at, turn_off};
use crate::plugins::calendar::of;
use crate::test_support::{owner_router, request, test_state};

const ME: &str = "me@example.org";
const TEAM: &str = "team@group.calendar.google.com";
const OTHER: &str = "colleague@example.org";
const PATH: &str = "/api/v1/profile/connections";

fn cal(id: &str, name: &str) -> Value {
    json!({"id": id, "summary": name, "backgroundColor": "#0088aa"})
}

impl Fake {
    fn set(&self, key: &str, status: u16, body: Value) {
        let pages = vec![(status, body)];
        self.script.lock().calendars.insert(key.into(), pages);
    }

    fn events(&self, id: &str, items: Value) {
        self.set(id, 200, json!({"accessRole": "owner", "items": items}));
    }

    /// Calendars requested since the last call.
    fn loads(&self) -> Vec<String> {
        std::mem::take(&mut self.script.lock().loads)
    }
}

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 10, 20, 6, 0, 0).unwrap()
}

fn timed(uid: &str, title: &str, start: &str, end: &str) -> Value {
    json!({"status": "confirmed", "iCalUID": uid, "summary": title, "eventType": "default",
        "start": {"dateTime": start}, "end": {"dateTime": end}})
}

fn days(uid: &str, title: &str, start: &str, end: &str) -> Value {
    json!({"iCalUID": uid, "summary": title, "start": {"date": start}, "end": {"date": end}})
}

/// Connected, without iCal, nothing loaded yet.
async fn start() -> (Ctx, Fake) {
    let http = Fake::start().await;
    let mut me = cal(ME, ME);
    me["primary"] = json!(true);
    let items = [cal(TEAM, "Team"), me, cal(OTHER, "Colleague")];
    http.set("list", 200, json!({ "items": items }));
    let (mut state, _rx) = test_state();
    Arc::get_mut(&mut state).unwrap().infra.google = Arc::new(http.google());
    let state = of(&state);
    join(&state, SUB);
    state.calendar.now.write().loaded(Vec::new());
    (state, http)
}

/// Only the calendars `on` are switched on.
async fn setup(on: &[&str]) -> (Ctx, Fake) {
    let (state, http) = start().await;
    assert_eq!(go(&state).await, None);
    only(&state, on);
    state.calendar.now.write().loaded(Vec::new());
    http.loads();
    (state, http)
}

fn join(state: &Ctx, sub: &str) {
    connect(state, CLIENT_ID.into(), sub.into(), REFRESH.into()).unwrap();
}

fn id(state: &Ctx) -> String {
    state.calendar.accounts.all().unwrap()[0].id.clone()
}

fn grant(state: &Ctx) -> Grant {
    let all = state.calendar.accounts.all().unwrap();
    all[0].access.grant().unwrap().clone()
}

async fn go(state: &Ctx) -> Option<Error> {
    poll_at(state, &id(state), now()).await
}

fn only(state: &Ctx, on: &[&str]) {
    let off = [ME, TEAM, OTHER].iter().filter(|c| !on.contains(c));
    turn_off(state, &id(state), off.map(|c| c.to_string()).collect()).unwrap();
}

fn shown_at(state: &Ctx, at: DateTime<Utc>) -> Vec<String> {
    let tz = chrono_tz::Europe::Zurich;
    let list = state.calendar.now.read().upcoming(at, tz);
    list.expect("loaded")
        .into_iter()
        .map(|a| format!("{} | {} | {}", a.date_label, a.summary, a.time_label))
        .collect()
}

fn shown(state: &Ctx) -> Vec<String> {
    shown_at(state, now())
}

fn view(state: &Ctx) -> Value {
    let all = json!(connections(&state.calendar.now.read()));
    let mut all = all.as_array().unwrap().iter();
    all.find(|c| c["kind"] == "account").unwrap().clone()
}

#[tokio::test]
async fn times_days_and_daylight_saving() {
    let (state, http) = setup(&[ME]).await;
    http.events(
        ME,
        json!([
            // Running since yesterday.
            days("long", "Trade fair", "2026-10-19", "2026-10-22"),
            days("day", "Holiday", "2026-10-21", "2026-10-22"),
            // A different time zone: 09:00 in New York is 15:00 in Zurich.
            timed(
                "ny",
                "Call",
                "2026-10-22T09:00:00-04:00",
                "2026-10-22T10:00:00-04:00"
            ),
            // Same local time before and after the clock change on 25 October.
            timed(
                "s1",
                "Standup",
                "2026-10-23T09:00:00+02:00",
                "2026-10-23T09:15:00+02:00"
            ),
            // The 25-hour day remains one day.
            days("dst", "Clock change", "2026-10-25", "2026-10-26"),
            timed(
                "s1",
                "Standup",
                "2026-10-26T09:00:00+01:00",
                "2026-10-26T09:15:00+01:00"
            ),
        ]),
    );
    assert_eq!(go(&state).await, None);
    assert_eq!(
        shown(&state),
        [
            "Mon 19 Oct | Trade fair | until 21 Oct",
            "Wed 21 Oct | Holiday | all day",
            "Thu 22 Oct | Call | 15:00 - 16:00",
            "Fri 23 Oct | Standup | 09:00 - 09:15",
            "Sun 25 Oct | Clock change | all day",
            "Mon 26 Oct | Standup | 09:00 - 09:15",
        ]
    );
}

#[tokio::test]
async fn cancelled_and_declined_are_missing_private_is_busy() {
    let (state, http) = setup(&[ME]).await;
    let ev = |uid: &str, extra: Value| {
        let mut e = timed(uid, uid, "2026-10-21T10:00:00Z", "2026-10-21T11:00:00Z");
        for (k, v) in extra.as_object().unwrap() {
            e[k] = v.clone();
        }
        e
    };
    let guest =
        |me: bool, answer: &str| json!({"attendees": [{"self": me, "responseStatus": answer}]});
    http.events(
        ME,
        json!([
            ev("cancelled", json!({"status": "cancelled"})),
            ev("declined", guest(true, "declined")),
            ev("accepted", guest(true, "accepted")),
            ev("pending", guest(true, "needsAction")),
            ev("someone else declines", guest(false, "declined")),
            ev("Office", json!({"eventType": "workingLocation"})),
            ev("private", json!({"summary": null, "visibility": "private"})),
            ev("untitled", json!({"summary": "  "})),
            {"iCalUID": "broken", "summary": "no time"},
            days("broken", "Nonsense", "yesterday", "2026-10-22"),
        ]),
    );
    assert_eq!(go(&state).await, None);
    let titles: Vec<String> = shown(&state)
        .iter()
        .map(|s| s.split(" | ").nth(1).unwrap().to_string())
        .collect();
    assert_eq!(
        titles,
        [
            "accepted",
            "pending",
            "someone else declines",
            "(no title)",
            "Busy"
        ]
    );
}

#[tokio::test]
async fn the_same_event_appears_once_even_next_to_ical() {
    let (state, http) = setup(&[ME, TEAM, OTHER]).await;
    let (start, end) = ("2026-10-21T10:00:00Z", "2026-10-21T11:00:00Z");
    // Shared as free/busy only; the copy with a title wins.
    let mut busy = timed("a@google.com", "", start, end);
    busy.as_object_mut().unwrap().remove("summary");
    let page = json!({"accessRole": "freeBusyReader", "items": [busy]});
    http.set(TEAM, 200, page);
    // Same series, different day: an event of its own.
    let next = ("2026-10-28T10:00:00Z", "2026-10-28T11:00:00Z");
    http.events(
        OTHER,
        json!([
            timed("a@google.com", "Review", "2026-10-21T12:00:00+02:00", end),
            timed("a@google.com", "Review", next.0, next.1),
        ]),
    );
    assert_eq!(go(&state).await, None);
    let mut ics = Vec::new();
    crate::plugins::calendar::ics::parse_ics(
        "BEGIN:VEVENT\nUID:a@google.com\nSUMMARY:Review\nDTSTART:20261021T100000Z\n\
         DTEND:20261021T110000Z\nEND:VEVENT\nBEGIN:VEVENT\nUID:b\nSUMMARY:iCal only\n\
         DTSTART:20261022T100000Z\nEND:VEVENT",
        chrono_tz::Europe::Zurich,
        now(),
        &mut ics,
    )
    .unwrap();
    state.calendar.now.write().loaded(ics);
    let want = [
        "Wed 21 Oct | Review | 12:00 - 13:00",
        "Thu 22 Oct | iCal only | 12:00",
        "Wed 28 Oct | Review | 11:00 - 12:00",
    ];
    assert_eq!(shown(&state), want);
    // Without the other copies, "Busy" remains.
    only(&state, &[TEAM]);
    state.calendar.now.write().loaded(Vec::new());
    assert_eq!(shown(&state), ["Wed 21 Oct | Busy | 12:00 - 13:00"]);
}

#[tokio::test]
async fn pages_past_empty_pages_and_stops_when_there_is_enough() {
    let (state, http) = setup(&[ME]).await;
    let page = |from: i64, n: i64, next: &str| {
        let items: Vec<_> = (from..from + n)
            .map(|i| {
                let t = (now() + TimeDelta::hours(i)).to_rfc3339();
                timed(&i.to_string(), &i.to_string(), &t, &t)
            })
            .collect();
        (200, json!({"items": items, "nextPageToken": next}))
    };
    let pages = vec![
        page(0, 3, "1"),
        page(3, 0, "2"),
        page(3, 60, "3"),
        page(63, 60, "4"),
    ];
    http.script.lock().calendars.insert(ME.into(), pages);
    assert_eq!(go(&state).await, None);
    assert_eq!(http.loads(), [ME, ME, ME], "page 4 is not needed");
    assert_eq!(state.calendar.now.read().feeds[0].events().count(), 50);
    let later = shown_at(&state, now() + TimeDelta::hours(47));
    assert_eq!(
        later.len(),
        3,
        "the reserve carries the display through an outage"
    );

    // Endless empty pages still come to an end.
    http.set(ME, 200, json!({"nextPageToken": "0"}));
    assert_eq!(go(&state).await, None);
    assert_eq!(http.loads().len(), 10);
}

/// After connecting, everything is on, including new calendars; what was switched off stays
/// off.
#[tokio::test]
async fn everything_is_on_and_new_calendars_appear_by_themselves() {
    let (state, http) = start().await;
    let known = |s: &Ctx| {
        s.calendar
            .now
            .read()
            .upcoming(now(), chrono_tz::UTC)
            .is_some()
    };
    assert!(!known(&state), "unknown, not empty");
    let day = |title: &str| json!([days(title, title, "2026-10-21", "2026-10-22")]);
    http.events(TEAM, day("Team"));
    http.events(OTHER, day("Colleague"));
    assert_eq!(go(&state).await, None);
    assert_eq!(http.loads(), ["list", ME, TEAM, OTHER]);
    assert_eq!(shown(&state).len(), 2);
    let entry = |id: &str, name: &str| json!({"id": id, "name": name, "color": "#0088aa", "primary": id == ME, "selected": true, "problem": false});
    let v = view(&state);
    assert_eq!(
        (&v["provider"], &v["name"], &v["last_sync"]),
        (&json!("google"), &json!(ME), &json!(now().timestamp()))
    );
    let want = json!([
        entry(ME, ME),
        entry(TEAM, "Team"),
        entry(OTHER, "Colleague")
    ]);
    assert_eq!(v["calendars"], want);

    // Switching off takes effect immediately; the list is not fetched every time.
    only(&state, &[ME, OTHER]);
    state.calendar.now.write().loaded(Vec::new());
    assert_eq!(shown(&state), ["Wed 21 Oct | Colleague | all day"]);
    assert_eq!(go(&state).await, None);
    assert_eq!(http.loads(), [ME, OTHER]);

    // Team is missing for a while, a new calendar appears, and someone consents again.
    let list = |items: Value| http.set("list", 200, json!({ "items": items }));
    http.events("new@x", day("New"));
    list(json!([cal(ME, ME), cal("new@x", "New")]));
    join(&state, SUB);
    state.calendar.now.write().loaded(Vec::new());
    assert_eq!(go(&state).await, None);
    assert_eq!(shown(&state), ["Wed 21 Oct | New | all day"]);
    turn_off(&state, &id(&state), vec![ME.into()]).unwrap();
    list(json!([cal(ME, ME), cal(TEAM, "Team")]));
    join(&state, SUB);
    assert_eq!(go(&state).await, None);
    let on = |i: usize| view(&state)["calendars"][i]["selected"].clone();
    assert_eq!([on(0), on(1)], [json!(false), json!(false)], "remembered");
}

#[tokio::test]
async fn two_accounts_and_disconnecting() {
    let (state, http) = start().await;
    http.events(
        ME,
        json!([days("a", "Trade fair", "2026-10-21", "2026-10-22")]),
    );
    assert_eq!(go(&state).await, None);
    join(&state, "1002");
    let ids = || -> Vec<String> {
        let all = state.calendar.accounts.all().unwrap();
        all.into_iter().map(|a| a.id).collect()
    };
    assert_eq!(ids().len(), 2);
    let second = ids()[1].clone();
    assert_eq!(poll_at(&state, &second, now()).await, None);
    state.calendar.now.write().loaded(Vec::new());
    assert_eq!(shown(&state).len(), 1, "the same event once");
    let first = id(&state);
    let gone = disconnect(&state, &first).await.unwrap();
    assert_eq!(gone, (Provider::Google, true));
    let asked = http.script.lock().asked.last().unwrap().clone();
    assert_eq!(asked["token"], REFRESH, "revoked at Google");
    assert_eq!(ids(), std::slice::from_ref(&second));
    disconnect(&state, &second).await.unwrap();
    state.calendar.now.write().loaded(Vec::new());
    assert!(shown(&state).is_empty());
    assert!(state.calendar.accounts.tokens.is_empty());
    assert!(disconnect(&state, &second).await.is_err());
}

/// Another client on this device cannot use the consent, but the consent is still there: only
/// Google can say that it is revoked.
#[tokio::test]
async fn after_a_change_of_the_client_disconnecting_still_asks_google() {
    let (state, http) = start().await;
    connect(&state, "former".into(), SUB.into(), REFRESH.into()).unwrap();
    assert_eq!(go(&state).await, Some(Error::Reconnect));
    assert_eq!(grant(&state).refresh_token, REFRESH);
    http.script.lock().revoke_status = 503;
    let gone = disconnect(&state, &id(&state)).await.unwrap();
    assert_eq!(gone, (Provider::Google, false));
    let asked = http.script.lock().asked.last().unwrap().clone();
    assert_eq!(asked["token"], REFRESH);
}

#[tokio::test]
async fn outage_keeps_events_and_shows_in_the_profile() {
    let (state, http) = setup(&[ME]).await;
    http.events(
        ME,
        json!([days("a", "Trade fair", "2026-10-21", "2026-10-22")]),
    );
    assert_eq!(go(&state).await, None);
    let before = shown(&state);
    assert_eq!(before.len(), 1);
    let reason = |r: &str| json!({"error": {"errors": [{"reason": r}]}});
    for (status, body, want) in [
        (401, json!({}), Error::Unauthorized),
        (403, reason("rateLimitExceeded"), Error::Busy(None)),
        (403, reason("accessNotConfigured"), Error::ApiOff),
        (403, reason("insufficientPermissions"), Error::Scope),
        (503, json!({}), Error::Busy(None)),
    ] {
        http.set(ME, status, body);
        assert_eq!(go(&state).await, Some(want));
        assert_eq!(view(&state)["problem"], want.code());
        assert_eq!(shown(&state), before, "{status}");
        assert!(state.calendar.now.read().failing_for().is_some());
    }
    // Revoked: the connection remembers it, and Google is not asked again.
    state.calendar.accounts.tokens.forget(&id(&state));
    http.script.lock().refresh_error = Some((400, "invalid_grant"));
    assert_eq!(go(&state).await, Some(Error::Reconnect));
    assert_eq!(grant(&state).refresh_token, "");
    assert_eq!(state.calendar.accounts.all().unwrap()[0].name, ME);
    changed(&state, &id(&state), |_| ()); // reads the file like the loop does
    let asked = http.script.lock().asked.len();
    assert_eq!(go(&state).await, Some(Error::Reconnect));
    assert_eq!(http.script.lock().asked.len(), asked);
    assert_eq!(view(&state)["reconnect"], true);
    // Consented again: same connection, same selection.
    http.script.lock().refresh_error = None;
    http.events(ME, json!([]));
    join(&state, SUB);
    assert_eq!(go(&state).await, None);
    assert_eq!(state.calendar.accounts.all().unwrap().len(), 1);
    assert_eq!(grant(&state).off.len(), 2);
    assert!(state.calendar.now.read().failing_for().is_none());
}

/// All are on by default: a broken one is not a failure and does not slow down the others.
#[tokio::test]
async fn a_failing_calendar_leaves_the_others_current() {
    let (state, http) = setup(&[TEAM, ME, OTHER]).await;
    http.events(TEAM, json!([days("t", "Old", "2026-10-21", "2026-10-22")]));
    assert_eq!(go(&state).await, None);
    http.events(ME, json!([days("m", "New", "2026-10-22", "2026-10-23")]));
    let want = ["Wed 21 Oct | Old | all day", "Thu 22 Oct | New | all day"];
    for (status, body) in [
        (404, json!({})),
        (503, json!({})),
        (200, json!({"items": "unreadable"})),
    ] {
        http.set(TEAM, status, body);
        http.loads();
        assert_eq!(go(&state).await, None, "{status}");
        assert_eq!(http.loads().len(), 3);
        state.calendar.now.write().loaded(Vec::new());
        assert_eq!(shown(&state), want);
        let v = view(&state);
        assert_eq!(v["problem"], Value::Null);
        assert_eq!(v["calendars"][1]["problem"], true);
        assert!(state.calendar.now.read().failing_for().is_none());
    }
    http.events(TEAM, json!([]));
    assert_eq!(go(&state).await, None);
    assert_eq!(view(&state)["calendars"][1]["problem"], false);
}

#[tokio::test]
async fn foreign_values_are_sanitized() {
    let (state, http) = start().await;
    http.set(
        "list",
        200,
        json!({"items": [
            {"id": "../../evil", "summary": "x", "primary": true},
            {"id": "gone@x", "summary": "x", "deleted": true},
            {"id": ME, "summary": "old", "summaryOverride": "My\nname", "primary": true,
             "backgroundColor": "red;background:url(//x)"},
        ]}),
    );
    let long = "ä".repeat(5000);
    http.events(ME, json!([days("a", &long, "2026-10-21", "2026-10-22")]));
    assert_eq!(go(&state).await, None);
    let c = &view(&state)["calendars"];
    assert_eq!(c.as_array().unwrap().len(), 1);
    assert_eq!(
        (&c[0]["name"], &c[0]["color"]),
        (&json!("My name"), &Value::Null)
    );
    assert_eq!(shown(&state)[0].matches('ä').count(), 200);
}

#[tokio::test]
async fn switches_and_disconnecting_via_the_api() {
    let (state, http) = start().await;
    let router = owner_router(&state.core); // new account: forgets the connection
    join(&state, SUB);
    let one = format!("{PATH}/{}", id(&state));
    let put = |off: Value| request(&router, Method::PUT, &one, Some(json!({ "off": off })));
    assert_eq!(put(json!([ME])).await.0, 503, "no list yet");
    assert_eq!(go(&state).await, None);
    assert_eq!(put(json!(["foreign@x"])).await.0, 400);
    assert_eq!(put(json!([ME, ME])).await.0, 204);
    assert_eq!(grant(&state).off, [ME]);
    let (status, list) = request(&router, Method::GET, PATH, None).await;
    assert_eq!((status.as_u16(), &list["google"]), (200, &json!(true)));
    assert!(!list.to_string().contains(REFRESH));
    // It is gone here even if Google does not answer.
    http.script.lock().revoke_status = 503;
    let gone = request(&router, Method::DELETE, &one, None).await;
    assert_eq!((gone.0.as_u16(), gone.1), (200, json!({"revoked": false})));
    assert!(state.calendar.accounts.all().unwrap().is_empty());
}
