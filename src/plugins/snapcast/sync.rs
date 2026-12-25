//! Multi-room sync: calibration click, client latencies and the calibration baseline.

use std::sync::Arc;

use axum::{
    extract::{Query, State},
    http::StatusCode,
    response::IntoResponse,
    Json,
};
use serde_json::json;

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
    host: String,
    id: String,
    latency_ms: i32,
    /// Display name (snapserver config.name, falling back to the host name).
    name: String,
}

impl From<snapctl::ClientSync> for ClientSyncDto {
    fn from(c: snapctl::ClientSync) -> Self {
        Self {
            connected: c.connected,
            host: c.host,
            id: c.id,
            latency_ms: c.latency_ms,
            name: c.name,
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
    // All speakers on the device report the same host name.
    for s in speakers::list(&state.db) {
        let id = s.id();
        if let Some(c) = clients.iter_mut().find(|c| c.id == id) {
            c.name = s.name;
        }
    }
    let baseline = db::try_kv_get(&state.db, KV_BASELINE)?
        .and_then(|b| serde_json::from_str::<serde_json::Value>(&b).ok());
    let clients = clients.into_iter().map(ClientSyncDto::from).collect();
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
fn max_latency(buffer_ms: i64) -> i64 {
    (buffer_ms - MIN_BUFFER_MS).max(0)
}

/// Sets the output latency of a client after the acoustic measurement. The caller computes
/// it: new = current + (arrival − earliest arrival). Values outside
/// `0..=`[`max_latency`] are rejected.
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
    match snapctl::set_latency(&b.id, b.latency_ms).await {
        Ok(()) => {
            db::log_event(
                &state.db,
                declared_actor(&ap),
                "audio",
                "set-latency",
                Some(&b.id),
                Some(&format!("{} ms", b.latency_ms)),
                "intern",
            );
            // The snapserver already has the latency; the baseline is only a reference, so a
            // failure to store it is logged and nothing more.
            if let Err(e) = update_baseline(&state.db, &b.id, b.latency_ms) {
                tracing::error!(error = %e, client = %b.id, "Could not store the sync baseline");
            }
            Ok((
                StatusCode::OK,
                Json(LatencySetDto {
                    id: b.id,
                    latency_ms: b.latency_ms,
                }),
            )
                .into_response())
        }
        Err(snapctl::SetLatencyErr::Unknown) => Err(AppError::NotFound("unknown client ID".into())),
        Err(snapctl::SetLatencyErr::NotConnected) => {
            Err(AppError::Conflict("client not connected".into()))
        }
        Err(snapctl::SetLatencyErr::Rpc) => Err(offline()),
    }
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

/// Stores the latency per client as baseline (kv `sync_baseline`, JSON map
/// id -> {latency_ms, ts}). Read, change and write happen under ONE lock, so two parallel
/// calibrations cannot lose an update.
fn update_baseline(db: &db::Db, id: &str, latency_ms: i32) -> db::DbResult<()> {
    let ts = db::now();
    db::try_kv_update(db, KV_BASELINE, |old| {
        baseline_writes(old, id, latency_ms, ts)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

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
        let clients = vec![snapctl::ClientSync {
            id: "geb-bt".into(),
            name: "Bluetooth Speaker".into(),
            host: "pi".into(),
            latency_ms: 7,
            connected: true,
        }];
        let baseline = Some(json!({ "geb-bt": { "latency_ms": 7, "ts": 1000 } }));
        assert_eq!(
            serde_json::to_string(&SyncStatusDto {
                baseline: baseline.clone(),
                clients: clients
                    .clone()
                    .into_iter()
                    .map(ClientSyncDto::from)
                    .collect(),
            })
            .unwrap(),
            serde_json::to_string(&json!({ "clients": clients, "baseline": baseline })).unwrap(),
        );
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
