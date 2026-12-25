//! A mock Microsoft (sign-in and Graph) on 127.0.0.1. Responses follow Microsoft's
//! documentation; they were not checked against the real service.

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{Form, Path, RawQuery};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Json;
use serde_json::{json, Value};

use super::*;
use crate::env_config::EnvConfig;
use crate::plugins::calendar::accounts::Accounts;
use crate::plugins::calendar::feeds::{connections, poll};
use crate::plugins::calendar::link::tests::serve;
use crate::plugins::calendar::{of, Calendar};
use crate::plugins::Plugins;
use crate::test_support::{request, test_state};

const LIST: &str = "/api/v1/profile/connections";
const FLOW: &str = "/api/v1/profile/outlook";

#[derive(Default)]
struct Script {
    /// Responses of the token endpoint in order; after that, [`ok`] applies.
    tokens: Vec<(u16, Value)>,
    asked: Vec<HashMap<String, String>>,
    /// A blocked calendar.
    broken: Option<&'static str>,
    /// Status with which Graph rejects everything.
    graph: Option<u16>,
    queries: Vec<String>,
}

type Shared = Arc<Mutex<Script>>;

fn error(name: &str, code: u64) -> (u16, Value) {
    (
        400,
        json!({"error": name, "error_description": "AADSTS: secret", "error_codes": [code]}),
    )
}

fn ok(n: usize) -> Value {
    json!({"token_type": "Bearer", "expires_in": 3600, "access_token": format!("access-secret-{n}"),
        "refresh_token": format!("refresh-secret-{n}")})
}

async fn graph(s: &Shared, h: &HeaderMap, query: Option<String>, body: Value) -> Response {
    let mut s = s.lock();
    s.queries.push(query.unwrap_or_default());
    let auth = h["authorization"].to_str().unwrap();
    assert!(auth.starts_with("Bearer access-secret-"));
    match s.graph {
        Some(status) => StatusCode::from_u16(status).unwrap().into_response(),
        None => Json(body).into_response(),
    }
}

async fn microsoft() -> (Ctx, Shared) {
    microsoft_with(|_| {}).await
}

async fn microsoft_with(change: impl Fn(&mut Microsoft)) -> (Ctx, Shared) {
    let script = Shared::default();
    let (a, b, c) = (script.clone(), script.clone(), script.clone());
    let app = axum::Router::new()
        .route(
            "/login/devicecode",
            post(|Form(f): Form<HashMap<String, String>>| async move {
                assert_eq!(f["scope"], SCOPE);
                match f["client_id"].as_str() {
                    "app-1" => Json(json!({"device_code": "device-secret", "user_code": "ABCD-EFGH",
                        "verification_uri": "https://microsoft.example/device", "expires_in": 900,
                        "interval": 5, "message": "…"})).into_response(),
                    _ => (StatusCode::BAD_REQUEST, Json(error("unauthorized_client", 700016).1)).into_response(),
                }
            }),
        )
        .route(
            "/login/token",
            post(move |Form(f): Form<HashMap<String, String>>| async move {
                let mut s = a.lock();
                s.asked.push(f);
                let n = s.asked.len();
                let next = (!s.tokens.is_empty()).then(|| s.tokens.remove(0));
                let (status, body) = next.unwrap_or_else(|| (200, ok(n)));
                (StatusCode::from_u16(status).unwrap(), Json(body))
            }),
        )
        .route(
            "/graph/me/calendars",
            get(move |h: HeaderMap, RawQuery(q): RawQuery| async move {
                graph(&b, &h, q, json!({"value": [
                    {"id": "fam=", "name": "Family", "hexColor": "", "isDefaultCalendar": false},
                    {"id": "main/1", "name": "Calendar", "hexColor": "#0078d4", "isDefaultCalendar": true,
                        "owner": {"name": "Alex", "address": "alex@example.com"}},
                ]})).await
            }),
        )
        .route(
            "/graph/me/calendars/{id}/calendarView",
            get(move |Path(id): Path<String>, h: HeaderMap, RawQuery(q): RawQuery| async move {
                if c.lock().broken == Some(id.as_str()) {
                    return StatusCode::NOT_FOUND.into_response();
                }
                let day = |d| (Utc::now() + TimeDelta::days(d)).format("%Y-%m-%d").to_string();
                let ev = |title: &str, d| json!({"subject": title, "iCalUId": title, "isAllDay": false,
                    "start": {"dateTime": format!("{}T09:00:00.0000000", day(d)), "timeZone": "UTC"},
                    "end": {"dateTime": format!("{}T10:00:00.0000000", day(d)), "timeZone": "UTC"}});
                let list = match id.as_str() {
                    "main/1" => vec![ev("Doctor", 1), ev("Meeting", 3)],
                    _ => vec![ev("Cinema", 2)],
                };
                graph(&c, &h, q, json!({"value": list})).await
            }),
        );
    let port = serve(app).await;
    let (mut state, _rx) = test_state();
    let env =
        EnvConfig::from_lookup(|k| (k == "PIDASH_MICROSOFT_CLIENT_ID").then(|| " app-1 ".into()));
    let mut accounts = Accounts::new(&env, None);
    accounts.microsoft.login = format!("http://127.0.0.1:{port}/login/");
    accounts.microsoft.graph = format!("http://127.0.0.1:{port}/graph/");
    accounts.microsoft.second = Duration::from_millis(1);
    change(&mut accounts.microsoft);
    let calendar = Arc::new(Calendar::with_accounts(accounts));
    Arc::get_mut(&mut state).unwrap().plugins =
        Plugins::new(vec![calendar], &state.db, &crate::tools::Tools::default());
    (of(&state), script)
}

async fn finished(state: &Ctx) -> State {
    for _ in 0..500 {
        let now = progress(state).expect("sign-in is running").state;
        if now != State::Waiting {
            return now;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("sign-in does not finish");
}

fn shown(state: &Ctx) -> Vec<String> {
    let cal = state.calendar.now.read();
    let list = cal.upcoming(Utc::now(), chrono_tz::UTC).unwrap_or_default();
    list.into_iter().map(|a| a.summary).collect()
}

fn view(state: &Ctx) -> Value {
    json!(connections(&state.calendar.now.read()))[0].clone()
}

/// Connects and returns the id.
async fn connected(state: &Ctx) -> String {
    start(state, None).await.unwrap();
    assert_eq!(finished(state).await, State::Connected);
    state.calendar.accounts.all().unwrap()[0].id.clone()
}

fn grant(state: &Ctx) -> Grant {
    match state.calendar.accounts.all().unwrap().remove(0).access {
        Access::Microsoft(g) => g,
        _ => panic!("not Microsoft"),
    }
}

#[tokio::test]
async fn connect_choose_and_disconnect() {
    let (state, script) = microsoft().await;
    let router = crate::test_support::owner_router(&state.core);
    let api = |m, path: String, body| {
        let router = router.clone();
        async move { request(&router, m, &path, body).await }
    };
    script.lock().tokens = vec![
        error("authorization_pending", 70016),
        (503, json!({})),
        error("slow_down", 0),
    ];
    let (status, body) = api(Method::POST, FLOW.into(), Some(json!({}))).await;
    assert_eq!(
        (status, &body["state"], &body["code"]),
        (StatusCode::OK, &json!("waiting"), &json!("ABCD-EFGH"))
    );
    assert_eq!(body["url"], "https://microsoft.example/device");
    assert_eq!(finished(&state).await, State::Connected);
    let mut seen = body.to_string() + &api(Method::GET, FLOW.into(), None).await.1.to_string();
    let first = script.lock().asked[0].clone();
    assert_eq!(
        first["grant_type"],
        "urn:ietf:params:oauth:grant-type:device_code"
    );
    assert_eq!(
        (first["client_id"].as_str(), first["device_code"].as_str()),
        ("app-1", "device-secret")
    );

    let id = state.calendar.accounts.all().unwrap()[0].id.clone();
    assert_eq!(poll(&state, &id).await, None);
    assert_eq!(
        shown(&state),
        ["Doctor", "Cinema", "Meeting"],
        "everything is on"
    );
    let body = api(Method::GET, LIST.into(), None).await.1;
    seen += &body.to_string();
    assert_eq!(body["outlook"], true);
    let c = &body["connections"][0];
    assert_eq!(
        (&c["provider"], &c["kind"], &c["name"]),
        (
            &json!("outlook"),
            &json!("account"),
            &json!("alex@example.com")
        )
    );
    assert_eq!(
        c["calendars"],
        json!([
            {"id": "main/1", "name": "Calendar", "color": "#0078d4", "primary": true, "selected": true, "problem": false},
            {"id": "fam=", "name": "Family", "color": null, "primary": false, "selected": true, "problem": false},
        ])
    );

    let one = format!("{LIST}/{id}");
    let choose = |ids: Value| api(Method::PUT, one.clone(), Some(json!({"off": ids})));
    assert_eq!(choose(json!(["foreign"])).await.0, 400);
    let query = script.lock().queries.last().unwrap().clone();
    assert!(
        query.contains("startDateTime=20") && query.contains("endDateTime=20"),
        "{query}"
    );
    assert_eq!(script.lock().asked.len(), 4, "the access token is kept");
    assert_eq!(choose(json!(["main/1", "main/1"])).await.0, 204);
    assert_eq!(
        shown(&state),
        ["Cinema"],
        "a calendar switched off disappears immediately"
    );

    assert_eq!(api(Method::DELETE, one, None).await.0, 200);
    assert!(shown(&state).is_empty());
    assert_eq!(poll(&state, &id).await, None);
    assert!(!seen.contains("secret"), "{seen}");
}

/// The account is removed while someone is still entering the code.
#[tokio::test]
async fn forgetting_also_ends_a_running_sign_in() {
    let (state, _script) = microsoft().await;
    connected(&state).await;
    let task = {
        start(&state, None).await.unwrap();
        let flow = state.calendar.accounts.microsoft.flow.lock();
        flow.as_ref().and_then(|f| f.task.clone()).unwrap()
    };
    state.plugins.forget_owner(&state.core).unwrap();
    while !task.is_finished() {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    assert!(progress(&state).is_none());
    assert!(state.calendar.accounts.all().unwrap().is_empty());
    assert!(state.calendar.accounts.tokens.is_empty());
}

#[tokio::test]
async fn declined_expired_and_blocked_by_the_company() {
    let (state, script) = microsoft().await;
    for (answer, want) in [
        (error("authorization_declined", 70020), State::Declined),
        (error("expired_token", 70019), State::Expired),
        (error("bad_verification_code", 70018), State::Expired),
        (error("invalid_grant", 90094), State::Blocked),
        (error("access_denied", 90095), State::Blocked),
        (error("other", 1), State::Failed),
        (
            (200, json!({"access_token": "a", "expires_in": 1})),
            State::Failed,
        ),
    ] {
        script.lock().tokens = vec![answer];
        start(&state, None).await.unwrap();
        assert_eq!(finished(&state).await, want);
    }
    assert!(state.calendar.accounts.all().unwrap().is_empty());
    cancel(&state);
    assert!(progress(&state).is_none());

    // Cancelled: no further polling.
    script.lock().tokens = vec![error("authorization_pending", 70016); 1000];
    start(&state, None).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    cancel(&state);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let asked = script.lock().asked.len();
    assert!(asked > 7);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(script.lock().asked.len(), asked);
}

#[tokio::test]
async fn wrong_app_id_and_no_network() {
    let (state, _script) = microsoft_with(|m| m.app = Some("wrong".into())).await;
    let e = start(&state, None).await.err().unwrap();
    assert_eq!(e.public_message(), Error::Setup.text());
    assert!(progress(&state).is_none());
    let (state, _script) = microsoft_with(|m| m.login = "http://127.0.0.1:1/".into()).await;
    let e = start(&state, None).await.err().unwrap();
    assert_eq!(e.public_message(), Error::Offline.text());
    assert!(progress(&state).is_none());
    let (state, _script) = microsoft_with(|m| m.app = None).await;
    assert!(matches!(
        start(&state, None).await,
        Err(AppError::Coded {
            status: StatusCode::NOT_FOUND,
            ..
        })
    ));
    assert!(progress(&state).is_none());
}

#[tokio::test]
async fn outages_keep_the_last_events() {
    let (state, script) = microsoft().await;
    let id = connected(&state).await;
    assert_eq!(poll(&state, &id).await, None);
    let all = ["Doctor", "Cinema", "Meeting"];
    assert_eq!(shown(&state), all);

    // One calendar is missing.
    script.lock().broken = Some("fam=");
    assert_eq!(poll(&state, &id).await, None);
    assert_eq!(shown(&state), all);
    assert_eq!(view(&state)["calendars"][1]["problem"], true);
    script.lock().broken = None;
    // Graph is overloaded; after a 401 the next round gets a new token.
    script.lock().graph = Some(429);
    assert!(matches!(poll(&state, &id).await, Some(Error::Busy(_))));
    script.lock().graph = Some(401);
    let asked = script.lock().asked.len();
    assert_eq!(poll(&state, &id).await, Some(Error::Unauthorized));
    script.lock().graph = None;
    assert_eq!(poll(&state, &id).await, None);
    assert_eq!(script.lock().asked.len(), asked + 1);
    assert_eq!(view(&state)["problem"], Value::Null);

    // First disrupted, then blocked, then revoked.
    let round = async |answer: (u16, Value)| {
        state.calendar.accounts.tokens.forget(&id);
        script.lock().tokens = vec![answer];
        poll(&state, &id).await
    };
    assert_eq!(round((503, json!({}))).await, Some(Error::Busy(None)));
    assert_eq!(
        round(error("invalid_grant", 90094)).await,
        Some(Error::Blocked)
    );
    assert_eq!(
        round(error("unauthorized_client", 700016)).await,
        Some(Error::Setup)
    );
    assert!(!grant(&state).refresh_token.is_empty());
    assert_eq!(
        round(error("invalid_grant", 700082)).await,
        Some(Error::Reconnect)
    );
    assert_eq!(shown(&state), all);
    assert_eq!(view(&state)["reconnect"], true);
    assert_eq!(grant(&state).refresh_token, "");
    let asked = script.lock().asked.len();
    script.lock().tokens.clear();
    changed(&state, &id, |_| ()); // reads the file like the loop does
    assert_eq!(poll(&state, &id).await, Some(Error::Reconnect));
    assert_eq!(
        script.lock().asked.len(),
        asked,
        "Microsoft is not asked again"
    );

    // Reconnected: same connection, same selection.
    let off = vec!["fam=".to_string()];
    crate::plugins::calendar::feeds::turn_off(&state, &id, off).unwrap();
    start(&state, Some(id.clone())).await.unwrap();
    assert_eq!(finished(&state).await, State::Connected);
    assert_eq!(poll(&state, &id).await, None);
    assert_eq!(state.calendar.accounts.all().unwrap().len(), 1);
    assert_eq!((grant(&state).off.len(), shown(&state).len()), (1, 2));
    assert_eq!(view(&state)["reconnect"], false);
    assert!(matches!(
        start(&state, Some("gone".into())).await,
        Err(AppError::Coded {
            status: StatusCode::NOT_FOUND,
            ..
        })
    ));
}

#[tokio::test]
async fn refresh_token_is_saved_at_most_daily() {
    let (state, _script) = microsoft().await;
    let id = connected(&state).await;
    let accounts = &state.calendar.accounts;
    let first = grant(&state).refresh_token;
    accounts.tokens.forget(&id);
    assert_eq!(poll(&state, &id).await, None);
    assert_eq!(grant(&state).refresh_token, first);
    accounts.edit_grant(&id, |g| g.saved -= SAVE_EVERY).unwrap();
    accounts.tokens.forget(&id);
    changed(&state, &id, |_| ());
    assert_eq!(poll(&state, &id).await, None);
    assert_ne!(grant(&state).refresh_token, first);
}

#[tokio::test]
async fn the_token_only_goes_to_graph() {
    let app = axum::Router::new().route(
        "/graph/x",
        get(|| async { Json(json!({"value": [], "@odata.nextLink": "https://evil.example/x"})) }),
    );
    let port = serve(app).await;
    let mut ms = Microsoft::new(None);
    ms.graph = format!("http://127.0.0.1:{port}/graph/");
    let url = graph_url(&ms, &["x"], &[]).unwrap();
    let got = pages::<Value>(&ms, "t", url, 10).await;
    assert_eq!(got, Err(Error::Calendar));
}

#[test]
fn events_are_translated() {
    let tz = chrono_tz::Europe::Zurich;
    let ev = |v: Value| event(serde_json::from_value(v).unwrap(), tz);
    let at = |t: &str, z: &str| json!({"dateTime": t, "timeZone": z});
    let day = json!({"subject": "Vacation", "isAllDay": true, "iCalUId": "u",
        "start": at("2026-11-02T00:00:00.0000000", "UTC"), "end": at("2026-11-04T00:00:00.0000000", "UTC")});
    let e = ev(day).unwrap();
    assert_eq!(
        e.start.to_rfc3339(),
        "2026-11-01T23:00:00+00:00",
        "midnight on the device"
    );
    assert_eq!(
        ((e.end - e.start).num_days(), e.all_day, e.uid.as_str()),
        (2, true, "u")
    );
    let short = json!({"isAllDay": true, "start": at("2026-03-29T00:00:00", "UTC")});
    let e = ev(short).unwrap();
    assert_eq!((e.end - e.start).num_hours(), 23, "the clock change");
    let timed = |extra: Value| {
        let mut v =
            json!({"subject": "", "start": at("2026-11-05T09:00:00", "Eastern Standard Time")});
        v.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        ev(v)
    };
    let e = timed(json!({})).unwrap();
    assert_eq!(
        (e.start.to_rfc3339().as_str(), e.summary.as_str()),
        ("2026-11-05T14:00:00+00:00", "(no title)")
    );
    assert_eq!(e.start, e.end);
    assert_eq!(
        timed(json!({"sensitivity": "private"})).unwrap().summary,
        BUSY
    );
    assert!(timed(json!({"isCancelled": true})).is_none());
    assert!(timed(json!({"responseStatus": {"response": "declined"}})).is_none());
    assert!(timed(json!({"start": at("99999-01-01T00:00:00", "UTC")})).is_none());
    let far = at("+262142-12-31T23:59:59", "Tonga Standard Time");
    assert!(timed(json!({ "start": far })).is_none());
    assert!(timed(json!({"start": null})).is_none());
    let long = "x".repeat(1_000_000);
    let e = timed(json!({"subject": long, "iCalUId": long})).unwrap();
    assert_eq!((e.summary.len(), e.uid.as_str()), (200, ""));
}
