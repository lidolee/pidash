//! Multi-room sync: calibration click, client latencies and the calibration baseline.

use std::sync::Arc;

use axum::{
    extract::{Query, State},
    http::StatusCode,
    response::IntoResponse,
    Json,
};
use std::collections::{BTreeSet, HashMap};
use std::future::Future;

use serde_json::{json, Value};

use super::care::{self, State as ClientState};
use super::{snapctl, speakers};
use crate::db::{self};
use crate::error::AppError;
use crate::extract::{declared_actor, ActorParam, JsonBody};
use crate::output::offline;
use crate::{audio, AppState};

type ApiResult = Result<axum::response::Response, AppError>;

/// Whether any event (epoch seconds) is within `guard` seconds of `now`, before or after,
/// limit included.
fn too_close(event_epochs: &[i64], now: i64, guard: i64) -> bool {
    event_epochs.iter().any(|&e| (e - now).abs() <= guard)
}

/// Plays the calibration click for measuring multi-room sync. Refuses with **409** when a
/// scheduled prayer or Friday event, or a pending test event, is within ±10 min: a click
/// must never overlap the adhan. The click goes through the audio engine (see
/// `audio::calibrate`) and thus reaches all clients sample-synchronously via snapserver.
pub(super) async fn api_calibrate(
    State(state): State<Arc<AppState>>,
    Query(ap): Query<ActorParam>,
) -> ApiResult {
    const GUARD_SECS: i64 = 600; // ±10 min
    let now = db::now();
    let s = { state.settings.read().clone() };
    let mut events = state.plugins.announcements(&s, chrono::Utc::now());
    if let Some(te) = state.test_event.read().clone() {
        events.push(te);
    }
    // Name the first event in the way.
    if let Some(e) = events
        .iter()
        .find(|e| too_close(&[e.epoch], now, GUARD_SECS))
    {
        return Err(AppError::Conflict(format!(
            "event too close ({}, {} s) – calibration would overlap the adhan",
            e.label,
            e.epoch - now
        )));
    }
    state.audio.calibrate();
    db::log_event(
        &state.db,
        declared_actor(&ap),
        "audio",
        "calibration-click",
        None,
        Some("started"),
        "intern",
    );
    Ok((
        StatusCode::ACCEPTED,
        Json(CalibrateDto {
            dauer_s: audio::CALIBRATION_SECS,
            duration_s: audio::CALIBRATION_SECS,
            status: "calibration click started",
        }),
    )
        .into_response())
}

/// Response to the calibration click (fields in alphabetical order).
#[derive(serde::Serialize)]
struct CalibrateDto {
    /// Old name of `duration_s`, for clients that still read it.
    dauer_s: f64,
    duration_s: f64,
    status: &'static str,
}

/// One client in the sync status. A separate DTO because the JSON fields are in
/// alphabetical order, unlike those of [`snapctl::ClientSync`].
#[derive(serde::Serialize)]
struct ClientSyncDto {
    connected: bool,
    /// Seconds since snapserver last saw a client that is not connected; `null` if it is
    /// connected or snapserver does not say.
    gone_s: Option<i64>,
    host: String,
    id: String,
    latency_ms: i32,
    /// Display name (snapserver config.name, falling back to the host name).
    name: String,
    /// A speaker PiDash plays through itself ([`own_speakers`]): cannot be removed.
    own: bool,
    state: ClientState,
}

/// The clients as the API lists them at the time `now` (epoch seconds). `own`: see
/// [`own_speakers`].
fn listed(clients: &[snapctl::ClientSync], own: &BTreeSet<String>, now: i64) -> Vec<ClientSyncDto> {
    let one = |c: &snapctl::ClientSync| ClientSyncDto {
        connected: c.connected,
        gone_s: care::gone_s(c, now),
        host: c.host.clone(),
        id: c.id.clone(),
        latency_ms: c.latency_ms,
        name: c.name.clone(),
        own: own.contains(&c.id),
        state: care::state_of(c, clients),
    };
    clients.iter().map(one).collect()
}

/// The names the owner gave the speakers of the device: they all report the same host name.
pub(super) fn name_speakers(db: &db::Db, clients: &mut [snapctl::ClientSync]) {
    for s in speakers::list(db) {
        let id = s.id();
        if let Some(c) = clients.iter_mut().find(|c| c.id == id) {
            c.name = s.name;
        }
    }
}

/// Sync status: clients plus the last baseline set (fields in alphabetical order).
/// `baseline` is any JSON value or `null`.
#[derive(serde::Serialize)]
struct SyncStatusDto {
    baseline: Option<serde_json::Value>,
    clients: Vec<ClientSyncDto>,
}

/// kv key of the calibration baseline.
const KV_BASELINE: &str = "sync_baseline";
/// An unreadable baseline is saved here before it is replaced.
const KV_BASELINE_CORRUPT: &str = "sync_baseline.corrupt";

/// Current sync status: all snapserver clients with latency and connection state, plus the
/// last calibration baseline.
pub(super) async fn api_sync_status(State(state): State<Arc<AppState>>) -> ApiResult {
    let mut clients = snapctl::clients_status().await.ok_or_else(offline)?;
    name_speakers(&state.db, &mut clients);
    let baseline = db::try_kv_get(&state.db, KV_BASELINE)?
        .and_then(|b| serde_json::from_str::<serde_json::Value>(&b).ok());
    let clients = listed(&clients, &own_speakers(&state.db), db::now());
    Ok(Json(SyncStatusDto { baseline, clients }).into_response())
}

#[derive(serde::Deserialize)]
pub(super) struct LatencyReq {
    id: String,
    latency_ms: i32,
}

/// Response to setting a client latency (fields in alphabetical order).
#[derive(serde::Serialize)]
struct LatencySetDto {
    id: String,
    latency_ms: i32,
}

/// What must remain of snapserver's buffer: snapweb and snapclient play `buffer − latency` after
/// the server has read a sample, and need some time for it.
const MIN_BUFFER_MS: i64 = 200;

/// Largest output latency for a client of a snapserver with this buffer.
pub(super) fn max_latency(buffer_ms: i64) -> i64 {
    (buffer_ms - MIN_BUFFER_MS).max(0)
}

/// Sets the output latency of a client after the acoustic measurement and makes it the target
/// that PiDash keeps for this client. The caller computes it: new = current + (arrival −
/// earliest arrival). Values outside `0..=`[`max_latency`] are rejected.
pub(super) async fn api_sync_set(
    State(state): State<Arc<AppState>>,
    Query(ap): Query<ActorParam>,
    JsonBody(b): JsonBody<LatencyReq>,
) -> ApiResult {
    let buffer = state.output.delay_ms();
    let max = max_latency(buffer);
    if !(0..=max).contains(&i64::from(b.latency_ms)) {
        return Err(AppError::BadRequest(format!(
            "latency_ms must be 0..={max} (buffer {buffer} ms)"
        )));
    }
    set_through(snapctl::rpc, &state.db, &b.id, b.latency_ms).await?;
    let (actor, id) = (declared_actor(&ap), Some(b.id.as_str()));
    let set = format!("{} ms", b.latency_ms);
    db::log_event(
        &state.db,
        actor,
        "audio",
        "set-latency",
        id,
        Some(&set),
        "intern",
    );
    let (id, latency_ms) = (b.id, b.latency_ms);
    Ok(Json(LatencySetDto { id, latency_ms }).into_response())
}

/// The client `id` among those snapserver knows through `call`. 404 if it does not know it, 503
/// if it does not answer.
async fn known<F: Future<Output = Option<Value>>>(
    call: &impl Fn(&'static str, Option<Value>) -> F,
    id: &str,
) -> Result<snapctl::ClientSync, AppError> {
    let status = call("Server.GetStatus", None).await.ok_or_else(offline)?;
    let mut clients = snapctl::parse_clients(&status).into_iter();
    let unknown = || AppError::NotFound("unknown client ID".into());
    clients.find(|c| c.id == id).ok_or_else(unknown)
}

/// Did snapserver do it? 503 otherwise.
async fn ordered<F: Future<Output = Option<Value>>>(
    call: &impl Fn(&'static str, Option<Value>) -> F,
    method: &'static str,
    params: Value,
) -> Result<(), AppError> {
    let answer = call(method, Some(params)).await;
    let done = answer.is_some_and(|v| v.get("result").is_some());
    done.then_some(()).ok_or_else(offline)
}

/// Makes `ms` the latency of the connected client `id`, through `call` (seam for tests). The
/// target is stored BEFORE snapserver gets the value: [`care`] sets whatever is stored, so a
/// value that reached snapserver alone would be taken back, and one that reached only the
/// database is set in its next round.
async fn set_through<F: Future<Output = Option<Value>>>(
    call: impl Fn(&'static str, Option<Value>) -> F,
    db: &db::Db,
    id: &str,
    ms: i32,
) -> Result<(), AppError> {
    if !known(&call, id).await?.connected {
        return Err(AppError::Conflict("client not connected".into()));
    }
    update_baseline(db, id, ms)?;
    let params = json!({ "id": id, "latency": ms });
    ordered(&call, "Client.SetLatency", params).await
}

/// Removes a client that will not come back from snapserver. A connected one cannot be removed,
/// it would be back at once; the speakers of the device cannot either ([`own_speaker`]). What was
/// measured for the client stays stored, as when [`care`] deletes one: a click must not throw a
/// measurement away, and the value is set again if the client returns.
pub(super) async fn api_sync_forget(
    State(state): State<Arc<AppState>>,
    axum::extract::Path(id): axum::extract::Path<String>,
    Query(ap): Query<ActorParam>,
) -> Result<StatusCode, AppError> {
    forget_through(snapctl::rpc, &state.db, &id).await?;
    let (actor, id) = (declared_actor(&ap), Some(id.as_str()));
    db::log_event(
        &state.db,
        actor,
        "audio",
        "forget-client",
        id,
        Some("ok"),
        "intern",
    );
    Ok(StatusCode::NO_CONTENT)
}

/// The ids of the speakers PiDash plays through itself: the first one, and the further ones of
/// the device.
fn own_speakers(db: &db::Db) -> BTreeSet<String> {
    let more = speakers::list(db).into_iter().map(|s| s.id());
    more.chain([snapctl::BT_ID.to_string()]).collect()
}

/// [`api_sync_forget`] through `call` (seam for tests).
async fn forget_through<F: Future<Output = Option<Value>>>(
    call: impl Fn(&'static str, Option<Value>) -> F,
    db: &db::Db,
    id: &str,
) -> Result<(), AppError> {
    if own_speakers(db).contains(id) {
        let own = "this speaker belongs to the device";
        return Err(AppError::Conflict(own.into()));
    }
    if known(&call, id).await?.connected {
        return Err(AppError::Conflict("client is connected".into()));
    }
    ordered(&call, "Server.DeleteClient", json!({ "id": id })).await
}

/// The target latency per client id out of a stored baseline. Entries without a number, and a
/// baseline that cannot be read, name no target.
fn parse_targets(raw: Option<&str>) -> HashMap<String, i32> {
    let map = raw.and_then(|r| serde_json::from_str::<serde_json::Map<_, _>>(r).ok());
    let target = |(id, v): (String, Value)| {
        let ms = v["latency_ms"].as_i64()?;
        Some((id, i32::try_from(ms).ok()?))
    };
    map.into_iter().flatten().filter_map(target).collect()
}

/// The latency every client should have, as last set through the API.
pub(super) fn targets(db: &db::Db) -> HashMap<String, i32> {
    parse_targets(db::kv_get(db, KV_BASELINE).as_deref())
}

/// The kv writes for a new baseline, derived from the old value: sets entry `id` to
/// `{latency_ms, ts}` and keeps all other clients. An old value that is not a JSON object is
/// saved under [`KV_BASELINE_CORRUPT`] instead of being dropped silently, and the baseline
/// starts over.
fn baseline_writes(
    old: Option<String>,
    id: &str,
    latency_ms: i32,
    ts: i64,
) -> Vec<(String, String)> {
    let mut writes = Vec::new();
    let mut map = match old
        .as_deref()
        .map(serde_json::from_str::<serde_json::Map<_, _>>)
    {
        None => serde_json::Map::new(),
        Some(Ok(m)) => m,
        Some(Err(e)) => {
            tracing::warn!(error = %e, "Sync baseline unreadable, saved a copy and started over");
            if let Some(raw) = old {
                writes.push((KV_BASELINE_CORRUPT.to_string(), raw));
            }
            serde_json::Map::new()
        }
    };
    map.insert(
        id.to_string(),
        json!({ "latency_ms": latency_ms, "ts": ts }),
    );
    match serde_json::to_string(&map) {
        Ok(s) => writes.push((KV_BASELINE.to_string(), s)),
        Err(e) => tracing::error!(error = %e, "Could not serialize the sync baseline"),
    }
    writes
}

/// Stores the latency per client as its target (kv `sync_baseline`, JSON map
/// id -> {latency_ms, ts}). Read, change and write happen under ONE lock, so two parallel
/// calibrations cannot lose an update.
pub(super) fn update_baseline(db: &db::Db, id: &str, latency_ms: i32) -> db::DbResult<()> {
    let ts = db::now();
    db::try_kv_update(db, KV_BASELINE, |old| {
        baseline_writes(old, id, latency_ms, ts)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn too_close_is_symmetric_and_includes_the_limit() {
        const NOW: i64 = 1_000_000;
        const GUARD: i64 = 600;
        assert!(!too_close(&[], NOW, GUARD));
        assert!(too_close(&[NOW + 600], NOW, GUARD));
        assert!(too_close(&[NOW - 600], NOW, GUARD));
        assert!(too_close(&[NOW + 599], NOW, GUARD));
        assert!(too_close(&[NOW - 599], NOW, GUARD));
        assert!(!too_close(&[NOW + 601], NOW, GUARD));
        assert!(!too_close(&[NOW - 601], NOW, GUARD));
        assert!(too_close(
            &[NOW - 10_000, NOW + 599, NOW + 10_000],
            NOW,
            GUARD
        ));
        assert!(!too_close(&[NOW - 10_000, NOW + 10_000], NOW, GUARD));
    }

    /// The limit follows the buffer that snapserver really has.
    #[tokio::test]
    async fn a_latency_must_fit_into_the_buffer() {
        use crate::plugins::{snapcast::Snapcast, Plugin};
        use crate::test_support::{request, TestApp};
        for (buffer, max) in [(1000, 800), (500, 300), (1500, 1300), (100, 0)] {
            let output = Snapcast::new(None, buffer, false).output().unwrap();
            let app = TestApp::with_output(output);
            for latency_ms in [-1, max + 1] {
                let body = Some(json!({"id": "geb-bt", "latency_ms": latency_ms}));
                let path = "/api/v1/audio/sync";
                let (status, v) = request(&app.router, axum::http::Method::POST, path, body).await;
                assert_eq!(status, StatusCode::BAD_REQUEST);
                let want = format!("latency_ms must be 0..={max} (buffer {buffer} ms)");
                assert_eq!(v["error"]["message"], want);
            }
            assert_eq!(max_latency(buffer), max);
        }
    }

    #[test]
    fn calibrate_dto_json_is_stable() {
        assert_eq!(
            serde_json::to_string(&CalibrateDto {
                dauer_s: audio::CALIBRATION_SECS,
                duration_s: audio::CALIBRATION_SECS,
                status: "calibration click started",
            })
            .unwrap(),
            serde_json::to_string(&json!({
                "status": "calibration click started",
                "dauer_s": audio::CALIBRATION_SECS,
                "duration_s": audio::CALIBRATION_SECS,
            }))
            .unwrap(),
        );
    }

    #[test]
    fn sync_status_dto_json_is_stable() {
        let clients = [
            snapctl::ClientSync {
                id: "geb-bt".into(),
                name: "Bluetooth Speaker".into(),
                host: "pi".into(),
                latency_ms: 7,
                connected: true,
                ip: "127.0.0.1".into(),
                last_seen: 900,
                ..Default::default()
            },
            snapctl::ClientSync {
                id: "tv".into(),
                name: "Hall".into(),
                host: "tv".into(),
                ip: "10.0.0.5".into(),
                last_seen: 900,
                ..Default::default()
            },
        ];
        let baseline = Some(json!({ "geb-bt": { "latency_ms": 7, "ts": 1000 } }));
        let own = BTreeSet::from(["geb-bt".to_string()]);
        let dto = SyncStatusDto {
            baseline: baseline.clone(),
            clients: listed(&clients, &own, 1000),
        };
        let want = json!({ "baseline": baseline, "clients": [
            { "connected": true, "gone_s": null, "host": "pi", "id": "geb-bt", "latency_ms": 7,
              "name": "Bluetooth Speaker", "own": true, "state": "connected" },
            { "connected": false, "gone_s": 100, "host": "tv", "id": "tv", "latency_ms": 0,
              "name": "Hall", "own": false, "state": "missing" },
        ]});
        assert_eq!(serde_json::to_string(&dto).unwrap(), want.to_string());
    }

    #[test]
    fn a_further_speaker_of_the_device_is_listed_under_the_name_the_owner_gave_it() {
        let db = db::open_in_memory();
        let id = speakers::add(&db, "AA:BB:CC:DD:EE:FF", "Bathroom")
            .unwrap()
            .id();
        let client = |id: &str| snapctl::ClientSync {
            id: id.into(),
            name: "pi".into(),
            ..Default::default()
        };
        let mut clients = [client(&id), client("geb-bt")];
        name_speakers(&db, &mut clients);
        assert_eq!(clients.map(|c| c.name), ["Bathroom", "pi"]);
    }

    // ----------------- Setting and forgetting, on a snapserver of the test -----------------

    use super::super::care::tests::{away, client, Fake};

    fn status(e: Result<(), AppError>) -> StatusCode {
        e.map_or_else(|e| e.into_response().status(), |()| StatusCode::OK)
    }

    #[tokio::test]
    async fn a_latency_set_through_the_api_is_the_target_from_then_on() {
        let db = db::open_in_memory();
        let hall = away(client("hall", "hall", "10.0.0.6"), 60);
        let fake = Fake::new(vec![client("tv", "tv", "10.0.0.5"), hall]);
        let set = |id: &'static str, ms| set_through(|m, p| fake.call(m, p), &db, id, ms);
        assert_eq!(status(set("tv", 120).await), StatusCode::OK);
        let order = format!("Client.SetLatency {}", json!({"id": "tv", "latency": 120}));
        assert_eq!(fake.orders(), [order]);
        assert_eq!(targets(&db), HashMap::from([("tv".to_string(), 120)]));

        assert_eq!(status(set("nobody", 5).await), StatusCode::NOT_FOUND);
        assert_eq!(status(set("hall", 5).await), StatusCode::CONFLICT);
        assert_eq!(fake.orders(), [] as [&str; 0]);
        assert_eq!(targets(&db).len(), 1, "no target for what was refused");

        // snapserver does not take it: the target stands, and the care sets it later.
        *fake.refuses.lock() = "Client.SetLatency";
        assert_eq!(
            status(set("tv", 130).await),
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(targets(&db)["tv"], 130);
        *fake.refuses.lock() = "Server.GetStatus";
        assert_eq!(
            status(set("tv", 140).await),
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(targets(&db)["tv"], 130);
    }

    #[tokio::test]
    async fn a_client_that_is_gone_for_good_can_be_removed_and_its_target_stays() {
        let db = db::open_in_memory();
        update_baseline(&db, "tv", 120).unwrap();
        update_baseline(&db, "hall", 100).unwrap();
        let hall = away(client("hall", "hall", "10.0.0.6"), 60);
        let fake = Fake::new(vec![client("tv", "tv", "10.0.0.5"), hall]);
        let forget = |id: &'static str| forget_through(|m, p| fake.call(m, p), &db, id);
        assert_eq!(status(forget("tv").await), StatusCode::CONFLICT);
        assert_eq!(status(forget("nobody").await), StatusCode::NOT_FOUND);
        assert_eq!(fake.orders(), [] as [&str; 0]);
        *fake.refuses.lock() = "Server.DeleteClient";
        assert_eq!(
            status(forget("hall").await),
            StatusCode::SERVICE_UNAVAILABLE
        );
        *fake.refuses.lock() = "";
        fake.orders();
        assert_eq!(status(forget("hall").await), StatusCode::OK);
        let order = format!("Server.DeleteClient {}", json!({"id": "hall"}));
        assert_eq!(fake.orders(), [order]);
        // What was measured for it is kept: it is set again if the client ever comes back.
        let kept = HashMap::from([("tv".to_string(), 120), ("hall".to_string(), 100)]);
        assert_eq!(targets(&db), kept);
        assert_eq!(status(forget("hall").await), StatusCode::NOT_FOUND);
    }

    /// The speakers PiDash plays through itself are not for removing here, connected or not: the
    /// device starts them again, and they would come back without what was set for them.
    #[tokio::test]
    async fn the_speakers_of_the_device_cannot_be_removed() {
        let db = db::open_in_memory();
        let more = speakers::add(&db, "AA:BB:CC:DD:EE:FF", "Bathroom").unwrap();
        let (more, left) = (more.id(), "geb-bt-112233445566");
        assert_eq!(
            own_speakers(&db),
            BTreeSet::from(["geb-bt".into(), more.clone()])
        );
        update_baseline(&db, "geb-bt", 140).unwrap();
        let pi = |id: &str| away(client(id, "pi", "127.0.0.1"), 60);
        let fake = Fake::new(vec![pi("geb-bt"), pi(&more), pi(left)]);
        for id in ["geb-bt", more.as_str()] {
            let refused = forget_through(|m, p| fake.call(m, p), &db, id).await;
            let refused = refused.unwrap_err();
            assert_eq!(refused.to_string(), "this speaker belongs to the device");
            assert_eq!(status(Err(refused)), StatusCode::CONFLICT, "{id}");
        }
        assert_eq!(
            fake.orders(),
            [] as [&str; 0],
            "snapserver is not even asked"
        );
        assert_eq!(targets(&db)["geb-bt"], 140);
        // The app can say it in its language.
        let found = crate::i18n::find("this speaker belongs to the device").unwrap();
        assert_eq!(found["code"], "client_own");
        // One that the owner took away from the device is a leftover like any other.
        let gone = forget_through(|m, p| fake.call(m, p), &db, left).await;
        assert_eq!(status(gone), StatusCode::OK);
    }

    #[test]
    fn the_targets_are_the_numbers_of_the_baseline() {
        assert!(parse_targets(None).is_empty());
        assert!(parse_targets(Some("{broken")).is_empty());
        assert!(parse_targets(Some("[1]")).is_empty());
        let raw = json!({"a": {"latency_ms": 140, "ts": 1}, "b": {"ts": 2}, "c": 7,
                         "d": {"latency_ms": "12"}, "e": {"latency_ms": 99999999999i64}});
        let want = HashMap::from([("a".to_string(), 140)]);
        assert_eq!(parse_targets(Some(&raw.to_string())), want);
    }

    #[test]
    fn latency_set_dto_json_is_stable() {
        assert_eq!(
            serde_json::to_string(&LatencySetDto {
                id: "geb-bt".into(),
                latency_ms: 123,
            })
            .unwrap(),
            serde_json::to_string(&json!({ "id": "geb-bt", "latency_ms": 123 })).unwrap(),
        );
    }

    // ----------------- Baseline -----------------

    #[test]
    fn baseline_keeps_other_clients_and_saves_a_broken_one() {
        let w = baseline_writes(None, "a", 10, 1);
        assert_eq!(w.len(), 1);
        let w = baseline_writes(Some(w[0].1.clone()), "b", 20, 2);
        let v: Value = serde_json::from_str(&w[0].1).unwrap();
        assert_eq!(
            v,
            json!({"a": {"latency_ms": 10, "ts": 1}, "b": {"latency_ms": 20, "ts": 2}})
        );
        // Unreadable: save it first, then start over.
        let w = baseline_writes(Some("{broken".into()), "c", 5, 3);
        assert_eq!(
            w[0],
            (KV_BASELINE_CORRUPT.to_string(), "{broken".to_string())
        );
        let v: Value = serde_json::from_str(&w[1].1).unwrap();
        assert_eq!(v, json!({"c": {"latency_ms": 5, "ts": 3}}));
    }

    #[test]
    fn update_baseline_in_the_database() {
        let db = db::open_in_memory();
        update_baseline(&db, "a", 10).unwrap();
        update_baseline(&db, "b", 20).unwrap();
        let raw = db::try_kv_get(&db, KV_BASELINE).unwrap().unwrap();
        let v: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(v["a"]["latency_ms"], 10);
        assert_eq!(v["b"]["latency_ms"], 20);
    }
}
