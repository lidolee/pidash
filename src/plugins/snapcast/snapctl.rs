//! Small Snapcast control client: speaks the JSON-RPC control API of the local snapserver (TCP
//! 127.0.0.1:1705). It controls the volume of the speaker of the device (Snapcast client `geb-bt`);
//! browser clients have their own per-client volume and are not touched.

use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::TcpStream;

use super::Chain;
use crate::output::{duck, Level};
use crate::AppState;

const ADDR: &str = "127.0.0.1:1705";
const BT_ID: &str = "geb-bt";
/// How soon the level that is owed to `geb-bt` is tried again after a call to prayer stood in
/// its way.
const AFTER_CALL: Duration = Duration::from_secs(1);

/// Limit for the TCP connect to the local snapserver. 1 s is orders of magnitude more than
/// 127.0.0.1 needs; it only catches a connect that hangs (e.g. the server is restarting and the
/// connection is neither accepted nor refused). Applies to the RPC calls AND to the watcher's
/// initial connect; the watcher's event stream deliberately has NO read timeout (see `watch_once`).
const CONNECT_TIMEOUT: Duration = Duration::from_secs(1);

/// Limit for write + read (skipping notifications) of a single RPC. Normally an RPC takes
/// milliseconds; 2 s only matter when it really hangs.
const RPC_IO_TIMEOUT: Duration = Duration::from_secs(2);

/// How long the circuit breaker rejects further RPCs after a hang or connection error. The
/// dashboard polls the Bluetooth volume; without the breaker every request would wait for the
/// timeout again and queue up behind the mutex.
const BREAKER_OPEN: Duration = Duration::from_secs(3);

/// Simple circuit breaker for the RPC path: after a timeout or connection error it is "open" for
/// [`BREAKER_OPEN`] and rejects calls at once; then one attempt may pass (half-open), and its
/// result closes the breaker or opens it again. The time is passed in for testing.
#[derive(Debug, Default)]
struct Breaker {
    open_until: Option<Instant>,
}

impl Breaker {
    /// May an RPC be attempted now?
    fn allow(&self, now: Instant) -> bool {
        self.open_until.is_none_or(|t| now >= t)
    }
    /// Failure: open for [`BREAKER_OPEN`].
    fn trip(&mut self, now: Instant) {
        self.open_until = Some(now + BREAKER_OPEN);
    }
    /// Success: close.
    fn close(&mut self) {
        self.open_until = None;
    }
}

static BREAKER: parking_lot::Mutex<Breaker> = parking_lot::Mutex::new(Breaker { open_until: None });

/// What happens after a failed attempt.
#[derive(Debug, PartialEq, Eq)]
enum AfterFailure {
    /// An existing (possibly idle-closed) connection was broken -> connect again and resend once.
    Retry,
    /// Give up and open the breaker.
    GiveUp,
}

/// Decides after an I/O error. A timeout is NEVER retried (the server hangs, and a second attempt
/// only doubles the wait), nor is an error on a connection that was just opened. Only a fast error
/// (EOF/broken pipe) on an old connection is worth the one retry.
fn after_failure(kind: std::io::ErrorKind, fresh_conn: bool) -> AfterFailure {
    if kind == std::io::ErrorKind::TimedOut || fresh_conn {
        AfterFailure::GiveUp
    } else {
        AfterFailure::Retry
    }
}

/// The ONE persistent control connection for request/response RPCs. snapserver logs
/// "(ControlSessionTCP) … End of file" at every close, so a connection per RPC would, with the
/// panel polling every few seconds, fill the journal, which lives in RAM. The connection is opened
/// lazily, used serially (one RPC after another), dropped on any I/O error and reopened on the next
/// call. The `watch` task has its OWN connection for the notification stream.
///
/// RPCs go through the one mutex in turn. A hanging RPC costs at most `CONNECT_TIMEOUT` +
/// `RPC_IO_TIMEOUT` (1 s + 2 s) and then opens the [`Breaker`]: queued and new calls fail AT ONCE
/// instead of each waiting for their own timeout. Control RPCs are rare and normally take
/// milliseconds (measured on the Pi: an idle connection received 0 notifications in 60 s, so
/// nothing piles up in the read buffer).
struct Conn {
    reader: BufReader<OwnedReadHalf>,
    writer: OwnedWriteHalf,
}

static CTRL: OnceLock<tokio::sync::Mutex<Option<Conn>>> = OnceLock::new();
/// Consecutive request ID, unique per process, so that the `id` field tells the response apart from
/// notifications pushed in between.
static REQ_ID: AtomicU64 = AtomicU64::new(0);

/// Is this JSON line the response to our request `id`? snapserver responses carry `"id": <number>`,
/// notifications (`Client.OnVolumeChanged`, `Server.OnUpdate` …) carry NO `id`.
fn is_response_for(v: &Value, id: u64) -> bool {
    v.get("id").and_then(Value::as_u64) == Some(id)
}

/// Reads lines until one has the matching `id` (notifications, empty lines and broken JSON are
/// skipped). `UnexpectedEof` if the server closes the connection without a response. Generic so
/// that it can be tested with in-memory streams.
async fn read_until_id<R: AsyncBufRead + Unpin>(reader: &mut R, id: u64) -> std::io::Result<Value> {
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line).await?;
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "snapserver: connection closed before the response arrived",
            ));
        }
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        if let Ok(v) = serde_json::from_str::<Value>(t) {
            if is_response_for(&v, id) {
                return Ok(v);
            }
            // otherwise a notification or another id -> skip.
        }
    }
}

/// Opens a new control connection (with a connect timeout).
async fn connect() -> Option<Conn> {
    let stream = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(ADDR))
        .await
        .ok()?
        .ok()?;
    let (rd, wr) = stream.into_split();
    Some(Conn {
        reader: BufReader::new(rd),
        writer: wr,
    })
}

/// Sends a request over an existing connection and reads its response (write + read skipping
/// notifications, with a shared timeout).
async fn request_response(conn: &mut Conn, req: &[u8], id: u64) -> std::io::Result<Value> {
    let io = async {
        conn.writer.write_all(req).await?;
        read_until_id(&mut conn.reader, id).await
    };
    match tokio::time::timeout(RPC_IO_TIMEOUT, io).await {
        Ok(res) => res,
        Err(_) => Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "snapctl: RPC timeout",
        )),
    }
}

/// Sends a JSON-RPC request to snapserver over the persistent connection and returns the matching
/// response line. After a fast I/O error on the old connection (silent idle close, snapserver
/// restart) it reconnects once; timeouts and errors on fresh connections give up at once and open
/// the [`Breaker`].
async fn rpc(method: &str, params: Option<Value>) -> Option<Value> {
    rpc_with(method, params, true).await
}

/// Like [`rpc`]; `respect_breaker = false` ignores an open breaker (priority path for important
/// calls such as the adhan ducking). The result still closes or opens the breaker.
async fn rpc_with(method: &str, params: Option<Value>, respect_breaker: bool) -> Option<Value> {
    // Breaker open -> fail at once without touching the mutex.
    if respect_breaker && !BREAKER.lock().allow(Instant::now()) {
        return None;
    }
    let id = REQ_ID.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
    let mut req = json!({ "id": id, "jsonrpc": "2.0", "method": method });
    if let Some(p) = params {
        req["params"] = p;
    }
    let mut line = serde_json::to_string(&req).ok()?;
    line.push_str("\r\n");

    let mtx = CTRL.get_or_init(|| tokio::sync::Mutex::new(None));
    let mut guard = mtx.lock().await;
    // While waiting for the mutex, another call may have opened the breaker -> do not wait for a
    // timeout of our own as well.
    if respect_breaker && !BREAKER.lock().allow(Instant::now()) {
        return None;
    }

    // Up to two attempts (see `after_failure`).
    for _ in 0..2 {
        // Take the connection OUT of the guard and put it back only on success. If this future is
        // cancelled in the MIDDLE of `write_all` (the 20 s TimeoutLayer fires or the HTTP client
        // disappears), half a request line would remain in the socket; the next request would merge
        // with it and snapserver would answer with a parse error without an id. Taken out, such a
        // connection is simply dropped and the next RPC reconnects cleanly.
        let (mut conn, fresh) = match guard.take() {
            Some(c) => (c, false),
            None => match connect().await {
                Some(c) => (c, true),
                None => {
                    BREAKER.lock().trip(Instant::now());
                    return None;
                }
            },
        };
        match request_response(&mut conn, line.as_bytes(), id).await {
            Ok(v) => {
                *guard = Some(conn); // healthy -> keep it open for the next RPC
                BREAKER.lock().close();
                return Some(v);
            }
            Err(e) => {
                // Drop conn -> a retry connects anew.
                if after_failure(e.kind(), fresh) == AfterFailure::GiveUp {
                    BREAKER.lock().trip(Instant::now());
                    return None;
                }
            }
        }
    }
    BREAKER.lock().trip(Instant::now());
    None
}

/// Current Bluetooth volume (percent) and mute state.
pub async fn bt_get() -> Option<(u8, bool)> {
    bt_get_via(true).await
}

/// Like [`bt_get`], but ignores an open breaker. For an announcement: a hanging poll in the last
/// few seconds must not delay its volume until the next 60 s heartbeat.
pub async fn bt_get_priority() -> Option<(u8, bool)> {
    bt_get_via(false).await
}

async fn bt_get_via(respect_breaker: bool) -> Option<(u8, bool)> {
    let j = rpc_with("Server.GetStatus", None, respect_breaker).await?;
    volume_from_status(&j, BT_ID)
}

/// Sets the Bluetooth volume (0..=100) and mute.
pub async fn bt_set(percent: u8, muted: bool) -> bool {
    set_volume(BT_ID, percent, muted).await
}

/// Volume and mute state of any client.
pub async fn volume(id: &str) -> Option<(u8, bool)> {
    volume_from_status(&rpc("Server.GetStatus", None).await?, id)
}

pub async fn set_volume(id: &str, percent: u8, muted: bool) -> bool {
    rpc(
        "Client.SetVolume",
        Some(json!({ "id": id, "volume": { "muted": muted, "percent": percent.min(100) } })),
    )
    .await
    .map(|v| v.get("result").is_some())
    .unwrap_or(false)
}

// ------------------------------ Sync calibration --------------------------------

/// A Snapcast client with its configured output latency. `latency_ms` is `config.latency` (positive
/// = the client plays EARLIER, snapserver shortens its buffer by this value); `connected` =
/// currently connected. For measuring and monitoring multiroom sync (geb-bt vs. Snapweb browser
/// clients).
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct ClientSync {
    pub id: String,
    /// Display name: the `config.name` assigned in snapserver (e.g. "Kitchen"), otherwise the
    /// reported host name [`Self::host`]. Snapweb shows the same name.
    pub name: String,
    pub host: String,
    pub latency_ms: i32,
    pub connected: bool,
}

/// Error when setting the latency.
#[derive(Debug, PartialEq)]
pub enum SetLatencyErr {
    /// snapserver knows no client with this ID.
    Unknown,
    /// ID is known but not connected right now (setting the latency would be pointless).
    NotConnected,
    /// snapserver not reachable, or it rejected the call.
    Rpc,
}

/// Extracts the clients from a `Server.GetStatus` response.
fn parse_clients(v: &Value) -> Vec<ClientSync> {
    let mut out = Vec::new();
    let Some(groups) = v["result"]["server"]["groups"].as_array() else {
        return out;
    };
    for g in groups {
        let Some(clients) = g["clients"].as_array() else {
            continue;
        };
        for c in clients {
            let id = c["id"].as_str().unwrap_or("").to_string();
            if id.is_empty() {
                continue;
            }
            let host = c["host"]["name"].as_str().unwrap_or("").to_string();
            // Prefer the free name from snapserver (config.name) over the host name, so that wall
            // displays do not all show up as "Snapweb client".
            let cfg_name = c["config"]["name"]
                .as_str()
                .unwrap_or("")
                .trim()
                .to_string();
            let name = if cfg_name.is_empty() {
                host.clone()
            } else {
                cfg_name
            };
            out.push(ClientSync {
                id,
                name,
                host,
                latency_ms: c["config"]["latency"].as_i64().unwrap_or(0) as i32,
                connected: c["connected"].as_bool().unwrap_or(false),
            });
        }
    }
    out
}

/// All clients known to snapserver with latency and connection state.
pub async fn clients_status() -> Option<Vec<ClientSync>> {
    let j = rpc("Server.GetStatus", None).await?;
    Some(parse_clients(&j))
}

/// Is the Bluetooth speaker connected? `None` = snapserver not reachable. The client runs only
/// while the speaker is present (`geb-snapclient-run.sh`).
pub async fn bt_connected() -> Option<bool> {
    let clients = clients_status().await?;
    Some(clients.iter().any(|c| c.id == BT_ID && c.connected))
}

/// Sets a client's output latency (ms). Only for IDs that the server knows AND that are connected;
/// no IDs are hard-coded because the clients change (geb-bt, Snapweb UUIDs of the displays). Does
/// NOT clamp; limits belong in the caller's calibration logic.
pub async fn set_latency(id: &str, ms: i32) -> Result<(), SetLatencyErr> {
    let clients = clients_status().await.ok_or(SetLatencyErr::Rpc)?;
    match clients.iter().find(|c| c.id == id) {
        None => return Err(SetLatencyErr::Unknown),
        Some(c) if !c.connected => return Err(SetLatencyErr::NotConnected),
        _ => {}
    }
    let ok = rpc(
        "Client.SetLatency",
        Some(json!({ "id": id, "latency": ms })),
    )
    .await
    .map(|v| v.get("result").is_some())
    .unwrap_or(false);
    if ok {
        Ok(())
    } else {
        Err(SetLatencyErr::Rpc)
    }
}

/// Extracts a client's volume from a `Server.GetStatus` response.
fn volume_from_status(v: &Value, id: &str) -> Option<(u8, bool)> {
    for g in v["result"]["server"]["groups"].as_array()? {
        for c in g["clients"].as_array()? {
            if c["id"] == id {
                let p = c["config"]["volume"]["percent"].as_i64()?.clamp(0, 100) as u8;
                let m = c["config"]["volume"]["muted"].as_bool().unwrap_or(false);
                return Some((p, m));
            }
        }
    }
    None
}

/// Runs forever: keeps a connection to snapserver open, fetches the current Bluetooth volume on
/// (re)connecting and then listens for `Client.OnVolumeChanged` pushes. Every change, no matter
/// from where (app, Stream Deck, Snapcast app), goes straight into `AppState` and is pushed to the
/// open settings pages. If the connection drops, `bt_ok=false` is reported and it reconnects after
/// a short pause.
///
/// `chain` holds the level `geb-bt` still has to get from the output that was in use before.
pub async fn watch(state: Arc<AppState>, chain: &Chain) {
    loop {
        if watch_once(&state, chain).await.is_err() {
            let (p, m) = {
                let s = state.audio_state.read();
                (s.bt_percent, s.bt_muted)
            };
            state.set_bt(p, m, false);
        }
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
}

/// Gives `geb-bt` the level that is still owed, through `set`. snapserver also takes it for a
/// client it knows but that is not connected; for one it has never seen this fails and is tried
/// again when the client connects. `true`: a call to prayer stood in the way, try again soon.
async fn take_over<F: Future<Output = bool>>(
    state: &AppState,
    chain: &Chain,
    set: &impl Fn(Level) -> F,
) -> bool {
    let level = match chain.due(&state.db) {
        Ok(Some(level)) => level,
        Ok(None) => return false,
        Err(()) => return true,
    };
    // Not a change by the user: it does not belong in the history.
    duck::note(level.percent, level.muted);
    if set(level).await {
        chain.taken_over(&state.db);
        tracing::info!(
            ?level,
            "snapcast: continuing at the loudness of the local speaker"
        );
    }
    false
}

async fn watch_once(state: &Arc<AppState>, chain: &Chain) -> std::io::Result<()> {
    // Only the initial connect has a timeout. The event stream read in `follow` blocks
    // DELIBERATELY without one: hours can pass between two volume changes, and a read timeout
    // would break live updates. That is also why the watcher does NOT use `linesock::exchange`
    // but its own `BufReader::lines()`.
    let stream = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(ADDR))
        .await
        .map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::TimedOut, "snapserver connect timeout")
        })??;
    let set = |l: Level| bt_set(l.percent, l.muted);
    follow(state, chain, stream, AFTER_CALL, set).await
}

/// What `geb-bt` is told to have now.
fn seen(state: &AppState, chain: &Chain, percent: u8, muted: bool) {
    state.set_bt(percent, muted, true);
    chain.seen(&state.db, Level { percent, muted });
}

/// The event stream of snapserver on `stream`, until it ends. `set` gives `geb-bt` a level, on a
/// connection of its own. `retry`: how soon the level that is owed is tried again after a call to
/// prayer stood in its way.
async fn follow<F: Future<Output = bool>>(
    state: &Arc<AppState>,
    chain: &Chain,
    stream: TcpStream,
    retry: Duration,
    set: impl Fn(Level) -> F,
) -> std::io::Result<()> {
    let (rd, mut wr) = stream.into_split();

    // Ask for the current state on connecting; the response arrives as a normal line.
    let mut req = serde_json::to_string(&json!({
        "id": 1, "jsonrpc": "2.0", "method": "Server.GetStatus"
    }))
    .unwrap_or_default();
    req.push_str("\r\n");
    wr.write_all(req.as_bytes()).await?;
    let mut waiting = take_over(state, chain, &set).await;
    let mut again = tokio::time::Instant::now() + retry;

    let mut lines = BufReader::new(rd).lines();
    loop {
        // `next_line` is cancel safe: a line that is half read stays in the buffer.
        let line = tokio::select! {
            line = lines.next_line() => line?,
            _ = tokio::time::sleep_until(again), if waiting => {
                waiting = take_over(state, chain, &set).await;
                again = tokio::time::Instant::now() + retry;
                continue;
            }
        };
        let Some(line) = line else { break };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if let Some((p, m)) = volume_from_status(&v, BT_ID) {
            // Response to our Server.GetStatus.
            seen(state, chain, p, m);
        } else if v["method"] == "Client.OnVolumeChanged" && v["params"]["id"] == BT_ID {
            let p = v["params"]["volume"]["percent"]
                .as_i64()
                .unwrap_or(0)
                .clamp(0, 100) as u8;
            let m = v["params"]["volume"]["muted"].as_bool().unwrap_or(false);
            seen(state, chain, p, m);
        } else if v["method"] == "Client.OnConnect" && v["params"]["id"] == BT_ID {
            waiting = take_over(state, chain, &set).await;
            again = tokio::time::Instant::now() + retry;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        after_failure, is_response_for, parse_clients, read_until_id, AfterFailure, Breaker,
        ClientSync, BREAKER_OPEN, CONNECT_TIMEOUT, RPC_IO_TIMEOUT,
    };
    use serde_json::json;
    use std::time::{Duration, Instant};

    #[test]
    fn is_response_for_tells_responses_from_notifications() {
        // The response carries our id, a notification carries none, another id does not count.
        assert!(is_response_for(
            &json!({"id":7,"jsonrpc":"2.0","result":{}}),
            7
        ));
        assert!(!is_response_for(&json!({"id":8,"result":{}}), 7));
        assert!(!is_response_for(
            &json!({"method":"Client.OnVolumeChanged","params":{}}),
            7
        ));
    }

    #[tokio::test]
    async fn read_until_id_skips_notifications() {
        use tokio::io::{AsyncWriteExt, BufReader};
        let (client, mut server) = tokio::io::duplex(4096);
        tokio::spawn(async move {
            // Notification + another id + garbage, THEN the response to id=5.
            server
                .write_all(b"{\"method\":\"Client.OnVolumeChanged\",\"params\":{}}\n")
                .await
                .unwrap();
            server
                .write_all(b"{\"id\":4,\"result\":\"old\"}\n")
                .await
                .unwrap();
            server.write_all(b"not json\n").await.unwrap();
            server
                .write_all(b"{\"id\":5,\"result\":\"match\"}\n")
                .await
                .unwrap();
        });
        let mut r = BufReader::new(client);
        let v = read_until_id(&mut r, 5).await.unwrap();
        assert_eq!(v["result"], "match");
    }

    #[tokio::test]
    async fn read_until_id_eof_without_a_matching_response() {
        use tokio::io::{AsyncWriteExt, BufReader};
        let (client, server) = tokio::io::duplex(1024);
        tokio::spawn(async move {
            let mut s = server;
            s.write_all(b"{\"method\":\"Server.OnUpdate\"}\n")
                .await
                .unwrap();
            drop(s); // EOF before the matching response
        });
        let mut r = BufReader::new(client);
        let err = read_until_id(&mut r, 5)
            .await
            .expect_err("must return UnexpectedEof");
        assert_eq!(err.kind(), std::io::ErrorKind::UnexpectedEof);
    }

    #[test]
    fn parse_clients_reads_latency_and_connection() {
        // Modeled on a real Server.GetStatus response: geb-bt (native, 140 ms, connected), two
        // Snapweb browser clients (0 ms, connected) and a stale disconnected one.
        let v = json!({
            "result": { "server": { "groups": [
                { "clients": [
                    { "id": "geb-bt", "connected": true,
                      "host": { "name": "pidash" },
                      "config": { "latency": 140, "volume": { "percent": 50, "muted": false } } }
                ]},
                { "clients": [
                    { "id": "uuid-wall-2", "connected": true,
                      "host": { "name": "Snapweb client" },
                      "config": { "latency": 0, "name": "wall-2" } }
                ]},
                { "clients": [
                    { "id": "uuid-wall-1", "connected": true,
                      "host": { "name": "Snapweb client" },
                      "config": { "latency": 0, "name": "wall-1" } },
                    { "id": "uuid-stale", "connected": false,
                      "host": { "name": "old-host" },
                      "config": { "latency": 0 } }
                ]}
            ]}}
        });
        let cs = parse_clients(&v);
        assert_eq!(cs.len(), 4);
        let bt = cs.iter().find(|c| c.id == "geb-bt").unwrap();
        assert_eq!(
            bt,
            &ClientSync {
                id: "geb-bt".into(),
                // No config.name -> falls back to the host name.
                name: "pidash".into(),
                host: "pidash".into(),
                latency_ms: 140,
                connected: true,
            }
        );
        // The stale client is read but marked as disconnected (set_latency rejects it).
        let stale = cs.iter().find(|c| c.id == "uuid-stale").unwrap();
        assert!(!stale.connected);
        // Browser clients: latency 0, connected, AND config.name wins over the generic host name
        // "Snapweb client".
        let wall = cs.iter().find(|c| c.id == "uuid-wall-2").unwrap();
        assert!(wall.latency_ms == 0 && wall.connected);
        assert_eq!(wall.name, "wall-2");
        assert_eq!(wall.host, "Snapweb client");
        assert_eq!(
            cs.iter().find(|c| c.id == "uuid-wall-1").unwrap().name,
            "wall-1"
        );
    }

    #[test]
    fn parse_clients_empty_or_broken_response() {
        assert!(parse_clients(&json!({})).is_empty());
        assert!(parse_clients(&json!({ "result": { "server": { "groups": [] } } })).is_empty());
        // A client without an id is skipped.
        let v = json!({ "result": { "server": { "groups": [ { "clients": [ { "connected": true } ] } ] } } });
        assert!(parse_clients(&v).is_empty());
    }

    // ---- The watcher on a snapserver of the test ----

    use super::super::Chain;
    use crate::db;
    use crate::output::Level;
    use crate::test_support::TestApp;
    use std::sync::Arc;
    use tokio::io::AsyncWriteExt;

    fn l(percent: u8, muted: bool) -> Level {
        Level { percent, muted }
    }

    /// snapserver as the watcher sees it: lines go out through `to`, and `set` is every level
    /// that `geb-bt` was given.
    struct Server {
        to: tokio::net::TcpStream,
        set: Arc<parking_lot::Mutex<Vec<Level>>>,
        chain: Arc<Chain>,
        watcher: tokio::task::JoinHandle<()>,
    }

    impl Drop for Server {
        fn drop(&mut self) {
            self.watcher.abort();
        }
    }

    impl Server {
        /// `owed`: what `geb-bt` still has to get from the local speaker.
        async fn watched_by(app: &TestApp, owed: Option<Level>) -> Self {
            let chain = Arc::new(Chain {
                buffer_ms: 1000,
                direct: false,
                take_over: parking_lot::Mutex::new(owed),
            });
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let stream = tokio::net::TcpStream::connect(listener.local_addr().unwrap());
            let (stream, to) = (stream.await.unwrap(), listener.accept().await.unwrap().0);
            let set = Arc::new(parking_lot::Mutex::new(Vec::new()));
            let (state, held, noted) = (app.state.clone(), chain.clone(), set.clone());
            let watcher = tokio::spawn(async move {
                let set = |level: Level| {
                    noted.lock().push(level);
                    std::future::ready(true)
                };
                let retry = Duration::from_millis(30);
                let _ = super::follow(&state, &held, stream, retry, set).await;
            });
            Self {
                to,
                set,
                chain,
                watcher,
            }
        }

        async fn says(&mut self, line: serde_json::Value) {
            self.to
                .write_all(format!("{line}\n").as_bytes())
                .await
                .unwrap();
        }

        /// The answer to `Server.GetStatus`.
        async fn status(&mut self, percent: u8, muted: bool) {
            let volume = json!({"percent": percent, "muted": muted});
            let client = json!({"id": "geb-bt", "connected": true, "config": {"volume": volume}});
            let server = json!({"groups": [{"clients": [client]}]});
            self.says(json!({"id": 1, "jsonrpc": "2.0", "result": {"server": server}}))
                .await;
        }

        async fn changed(&mut self, percent: u8, muted: bool) {
            let volume = json!({"percent": percent, "muted": muted});
            let params = json!({"id": "geb-bt", "volume": volume});
            self.says(
                json!({"jsonrpc": "2.0", "method": "Client.OnVolumeChanged", "params": params}),
            )
            .await;
        }

        async fn connects(&mut self) {
            let params = json!({"id": "geb-bt", "client": {}});
            self.says(json!({"jsonrpc": "2.0", "method": "Client.OnConnect", "params": params}))
                .await;
        }
    }

    async fn until(what: &str, done: impl Fn() -> bool) {
        for _ in 0..500 {
            if done() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("never happened: {what}");
    }

    /// What the pages are told about `geb-bt`.
    fn shown(app: &TestApp) -> (u8, bool) {
        let s = app.state.audio_state.read();
        (s.bt_percent, s.bt_muted)
    }

    /// The level handed over from the local speaker may be muted. While a call to prayer has the
    /// speaker, its level wins; what is owed follows once the call has taken its own back.
    #[tokio::test]
    async fn the_level_that_is_owed_waits_for_the_call_to_prayer() {
        let app = TestApp::new();
        let kv = |key: &str, value: &str| db::kv_set(&app.state.db, key, value);
        kv("local_in_use", "1");
        kv("btduck_active", "1");
        kv("btduck_playing", "1");
        let mut server = Server::watched_by(&app, Some(l(30, true))).await;
        // The speaker connects in the middle of the call.
        server.status(70, false).await;
        server.connects().await;
        until("the call is shown", || shown(&app) == (70, false)).await;
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert_eq!(*server.set.lock(), [], "the call would be silent");
        // Over, but the level before it is not back yet.
        kv("btduck_playing", "0");
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert_eq!(*server.set.lock(), []);
        assert_eq!(*server.chain.take_over.lock(), Some(l(30, true)));
        // Now.
        kv("btduck_active", "0");
        until("handed over", || !server.set.lock().is_empty()).await;
        assert_eq!(*server.set.lock(), [l(30, true)]);
        until("noted", || server.chain.take_over.lock().is_none()).await;
        let in_use = db::kv_get(&app.state.db, "local_in_use");
        assert_eq!(in_use.as_deref(), Some("0"));
        // Once.
        server.connects().await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(server.set.lock().len(), 1);

        // Without a call: at once, as soon as snapserver answers.
        let server = Server::watched_by(&app, Some(l(30, true))).await;
        until("handed over", || !server.set.lock().is_empty()).await;
        assert_eq!(*server.set.lock(), [l(30, true)]);
    }

    /// Every level of `geb-bt` that is the user's is kept for the local speaker, in its scale:
    /// when Snapcast goes, with or without a word, that one starts from it.
    #[tokio::test]
    async fn the_last_level_of_geb_bt_is_kept_for_the_local_speaker() {
        let app = TestApp::new();
        let kept = || db::kv_get(&app.state.db, "local_level");
        let kv = |key: &str, value: &str| db::kv_set(&app.state.db, key, value);
        let mut server = Server::watched_by(&app, None).await;
        assert_eq!(kept(), None);
        server.status(70, false).await;
        until("first level", || kept().as_deref() == Some("61 0")).await;
        server.changed(35, true).await;
        until("a change", || kept().as_deref() == Some("41 1")).await;

        // The level of a call to prayer is not the user's; a change by hand during it is.
        kv("btduck_active", "1");
        server.changed(70, false).await;
        until("the call is shown", || shown(&app) == (70, false)).await;
        assert_eq!(kept().as_deref(), Some("41 1"));
        server.changed(50, false).await;
        until("a change during the call", || {
            kept().as_deref() == Some("50 0")
        })
        .await;
        kv("btduck_active", "0");

        // snapserver is gone and Snapcast is switched off: the level is still there.
        drop(server);
        app.state.set_bt(50, false, false);
        let plugin = app.state.plugins.find::<super::super::Snapcast>();
        crate::plugins::Plugin::stop(plugin, &app.state);
        assert_eq!(kept().as_deref(), Some("50 0"));
        // The node stands where the client of Snapcast left it.
        let pipewire = crate::output::local::tests::Fake::new();
        pipewire.nodes(&[(42, 58, crate::output::local::tests::BOX, "Volume: 0.80")]);
        let local = pipewire.local(&app.state.db, Some(crate::output::local::tests::MAC));
        local.prepare().await;
        assert_eq!(pipewire.log(), "default 42, volume 42 0.50, mute 42 0");

        // What `geb-bt` has before it got the level of the local speaker is not a level to keep.
        kv("local_level", "25 0");
        kv("btduck_active", "1");
        let mut server = Server::watched_by(&app, Some(l(9, false))).await;
        server.status(100, false).await;
        until("shown", || shown(&app) == (100, false)).await;
        assert_eq!(kept().as_deref(), Some("25 0"));
    }

    // ---- Circuit breaker + retry rules ----

    #[test]
    fn breaker_opens_after_a_failure_and_allows_again_after_expiry() {
        let t0 = Instant::now();
        let mut b = Breaker::default();
        assert!(b.allow(t0), "fresh: closed");
        b.trip(t0);
        assert!(!b.allow(t0));
        assert!(!b.allow(t0 + BREAKER_OPEN - Duration::from_millis(1)));
        // After it expires, one attempt may pass (half-open) ...
        assert!(b.allow(t0 + BREAKER_OPEN));
        // ... and if that fails, the next trip() opens it again from the new time.
        let t1 = t0 + BREAKER_OPEN;
        b.trip(t1);
        assert!(!b.allow(t1 + Duration::from_secs(1)));
        // Success closes it at once.
        b.close();
        assert!(b.allow(t1));
    }

    #[test]
    fn timeout_is_never_retried() {
        use std::io::ErrorKind::*;
        assert_eq!(after_failure(TimedOut, false), AfterFailure::GiveUp);
        assert_eq!(after_failure(TimedOut, true), AfterFailure::GiveUp);
    }

    #[test]
    fn fast_error_on_an_old_connection_is_retried_once() {
        use std::io::ErrorKind::*;
        for k in [UnexpectedEof, BrokenPipe, ConnectionReset] {
            assert_eq!(after_failure(k, false), AfterFailure::Retry, "{k:?}");
            // On a fresh connection it means the server is broken.
            assert_eq!(after_failure(k, true), AfterFailure::GiveUp, "{k:?}");
        }
    }

    #[test]
    fn worst_case_per_rpc_is_short() {
        // A stale connection fails at once, so the worst case is connect + I/O.
        assert!(CONNECT_TIMEOUT + RPC_IO_TIMEOUT <= Duration::from_secs(3));
    }
}
