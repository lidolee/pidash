//! Small Snapcast control client: speaks the JSON-RPC control API of the local snapserver (TCP
//! 127.0.0.1:1705). It controls the volume of the speaker of the device (Snapcast client `geb-bt`).
//! What it does to the other clients is decided in [`super::care`].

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
pub(super) const BT_ID: &str = "geb-bt";
/// How soon the level that is owed to `geb-bt` is tried again after a call to prayer stood in its
/// way or snapserver did not take it.
const AGAIN: Duration = Duration::from_secs(1);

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
pub(super) async fn rpc(method: &str, params: Option<Value>) -> Option<Value> {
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
    set_volume_through(rpc, id, percent, muted).await
}

/// [`set_volume`] with the way to snapserver (seam for tests). A client is also silent while its
/// group is muted, so whoever unmutes the client unmutes the group. The other clients of the group
/// stay as silent as they were: each is muted by itself instead.
async fn set_volume_through<F: Future<Output = Option<Value>>>(
    call: impl Fn(&'static str, Option<Value>) -> F,
    id: &str,
    percent: u8,
    muted: bool,
) -> bool {
    let order = |method, params| {
        let answer = call(method, Some(params));
        async { answer.await.is_some_and(|v| v.get("result").is_some()) }
    };
    let volume = |id: &str, percent: u8, muted: bool| {
        let volume = json!({ "muted": muted, "percent": percent.min(100) });
        order("Client.SetVolume", json!({ "id": id, "volume": volume }))
    };
    let done = volume(id, percent, muted).await;
    if !done || muted {
        return done;
    }
    let Some(status) = call("Server.GetStatus", None).await else {
        return false;
    };
    let Some((group, _)) = find(&status, id).filter(|(group, _)| is_muted(group)) else {
        return true;
    };
    // First of all: a call to prayer may be waiting for it.
    let audible = order("Group.SetMute", json!({ "id": group["id"], "mute": false })).await;
    if audible {
        for other in clients_of(group).filter(|c| c["id"] != id) {
            if let (Some(id), Some((percent, false))) = (other["id"].as_str(), own_volume(other)) {
                volume(id, percent, true).await;
            }
        }
    }
    audible
}

// ------------------------------ Sync calibration --------------------------------

/// A Snapcast client with its configured output latency. `latency_ms` is `config.latency` (positive
/// = the client plays EARLIER, snapserver shortens its buffer by this value); `connected` =
/// currently connected. For measuring and monitoring multiroom sync (geb-bt vs. Snapweb browser
/// clients).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ClientSync {
    pub id: String,
    /// Display name: the `config.name` assigned in snapserver (e.g. "Kitchen"), otherwise the
    /// reported host name [`Self::host`]. Snapweb shows the same name.
    pub name: String,
    /// Has it a `config.name` of its own? Somebody gave it one, in Snapweb or through the API.
    pub named: bool,
    pub host: String,
    pub latency_ms: i32,
    pub connected: bool,
    /// `host.ip`: the address the client connected from.
    pub ip: String,
    /// `lastSeen.sec`: snapserver stamps it at every time message of a connected client and when
    /// it disconnects (`server/server.cpp` in 0.35.0). 0 = snapserver does not say.
    pub last_seen: i64,
    /// `config.volume` of the client itself, whatever its group is.
    pub percent: u8,
    pub muted: bool,
}

/// Extracts the clients from a `Server.GetStatus` response.
pub(super) fn parse_clients(v: &Value) -> Vec<ClientSync> {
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
            let named = !cfg_name.is_empty();
            let name = if named { cfg_name } else { host.clone() };
            let (percent, muted) = own_volume(c).unwrap_or((100, false));
            out.push(ClientSync {
                id,
                name,
                named,
                host,
                latency_ms: c["config"]["latency"].as_i64().unwrap_or(0) as i32,
                connected: c["connected"].as_bool().unwrap_or(false),
                ip: c["host"]["ip"].as_str().unwrap_or("").trim().to_string(),
                last_seen: c["lastSeen"]["sec"].as_i64().unwrap_or(0),
                percent,
                muted,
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

/// The group of a client and the client itself in a `Server.GetStatus` response.
fn find<'a>(v: &'a Value, id: &str) -> Option<(&'a Value, &'a Value)> {
    let mut groups = v["result"]["server"]["groups"].as_array()?.iter();
    groups.find_map(|g| Some((g, clients_of(g).find(|c| c["id"] == id)?)))
}

fn clients_of(group: &Value) -> impl Iterator<Item = &Value> {
    group["clients"].as_array().into_iter().flatten()
}

fn is_muted(group: &Value) -> bool {
    group["muted"] == true
}

/// What a client itself is set to, whatever its group is.
fn own_volume(client: &Value) -> Option<(u8, bool)> {
    let volume = &client["config"]["volume"];
    let percent = volume["percent"].as_i64()?.clamp(0, 100) as u8;
    Some((percent, volume["muted"] == true))
}

/// Extracts a client's volume from a `Server.GetStatus` response. Muted with its group is muted.
fn volume_from_status(v: &Value, id: &str) -> Option<(u8, bool)> {
    let (group, client) = find(v, id)?;
    let (percent, muted) = own_volume(client)?;
    Some((percent, muted || is_muted(group)))
}

/// Runs forever: keeps a connection to snapserver open, fetches the current Bluetooth volume on
/// (re)connecting and then listens for `Client.OnVolumeChanged` and `Group.OnMute` pushes. Every
/// change, no matter from where (app, Stream Deck, Snapcast app), goes straight into `AppState` and
/// is pushed to the open settings pages. If the connection drops, `bt_ok=false` is reported and it
/// reconnects after a short pause.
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
/// client it knows but that is not connected. `true`: still owed, because a call to prayer stood
/// in the way or snapserver did not take it.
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
    let done = set(level).await;
    if done {
        chain.taken_over(&state.db);
        tracing::info!(
            ?level,
            "snapcast: continuing at the loudness of the local speaker"
        );
    }
    !done
}

async fn watch_once(state: &Arc<AppState>, chain: &Chain) -> std::io::Result<()> {
    // Only the initial connect has a timeout. The event stream read in `follow` blocks
    // DELIBERATELY without one: hours can pass between two volume changes, and a read timeout
    // would break live updates.
    let stream = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(ADDR))
        .await
        .map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::TimedOut, "snapserver connect timeout")
        })??;
    let set = |l: Level| bt_set(l.percent, l.muted);
    follow(state, chain, stream, AGAIN, set).await
}

/// Does this line of snapserver say that a client came, went or was changed behind our back? Then
/// [`super::care`] looks at once instead of at its next round. Also the answer to
/// `Server.GetStatus`: the watcher asks for it whenever it has connected, so after every restart
/// of snapserver.
fn concerns_clients(line: &Value) -> bool {
    const METHODS: [&str; 4] = [
        "Client.OnConnect",
        "Client.OnDisconnect",
        "Client.OnLatencyChanged",
        "Server.OnUpdate",
    ];
    let method = line["method"].as_str();
    method.is_some_and(|m| METHODS.contains(&m)) || line["result"]["server"].is_object()
}

/// What `geb-bt` is told to have now.
fn seen(state: &AppState, chain: &Chain, percent: u8, muted: bool) {
    state.set_bt(percent, muted, true);
    chain.seen(&state.db, Level { percent, muted });
}

/// The event stream of snapserver on `stream`, until it ends. `set` gives `geb-bt` a level, on a
/// connection of its own. `retry`: how soon the level that is owed is tried again.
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
    // For a client that snapserver has never seen, trying again is in vain until it connects.
    let mut known = false;
    let mut group_muted = false;

    let mut lines = BufReader::new(rd).lines();
    loop {
        // `next_line` is cancel safe: a line that is half read stays in the buffer.
        let line = tokio::select! {
            line = lines.next_line() => line?,
            _ = tokio::time::sleep_until(again), if waiting && known => {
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
        if concerns_clients(&v) {
            chain.changed.notify_one();
        }
        if let Some((p, m)) = volume_from_status(&v, BT_ID) {
            // Response to our Server.GetStatus.
            known = true;
            group_muted = find(&v, BT_ID).is_some_and(|(group, _)| is_muted(group));
            seen(state, chain, p, m);
        } else if v["method"] == "Group.OnMute" {
            // It names only the group, so ask again who is in it.
            wr.write_all(req.as_bytes()).await?;
        } else if v["method"] == "Client.OnVolumeChanged" && v["params"]["id"] == BT_ID {
            let p = v["params"]["volume"]["percent"]
                .as_i64()
                .unwrap_or(0)
                .clamp(0, 100) as u8;
            let m = v["params"]["volume"]["muted"].as_bool().unwrap_or(false);
            if group_muted && !m && duck::caused(p, m) {
                // Ours, and the group is unmuted right after it ([`set_volume`]).
                continue;
            }
            let m = m || group_muted;
            if chain.take_over.lock().is_some() && !duck::caused(p, m) {
                // Someone has chosen a level: that one holds, nothing is owed any more.
                chain.taken_over(&state.db);
            }
            seen(state, chain, p, m);
        } else if v["method"] == "Client.OnConnect" && v["params"]["id"] == BT_ID {
            known = true;
            waiting = take_over(state, chain, &set).await;
            again = tokio::time::Instant::now() + retry;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        after_failure, concerns_clients, is_response_for, parse_clients, read_until_id,
        set_volume_through, volume_from_status, AfterFailure, Breaker, ClientSync, BREAKER_OPEN,
        CONNECT_TIMEOUT, RPC_IO_TIMEOUT,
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
                      "host": { "name": "pidash", "ip": "127.0.0.1" },
                      "lastSeen": { "sec": 1488025696, "usec": 578142 },
                      "config": { "latency": 140, "volume": { "percent": 50, "muted": true } } }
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
                named: false,
                host: "pidash".into(),
                latency_ms: 140,
                connected: true,
                ip: "127.0.0.1".into(),
                last_seen: 1488025696,
                percent: 50,
                muted: true,
            }
        );
        // Without the fields: nothing known about the address and the time, and not muted.
        let bare = cs.iter().find(|c| c.id == "uuid-stale").unwrap();
        assert_eq!(
            (bare.ip.as_str(), bare.last_seen, bare.percent, bare.muted),
            ("", 0, 100, false)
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
        assert!(wall.named && !stale.named && !bt.named);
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

    /// The lines after which the care for the clients looks again, as snapserver 0.35.0 documents
    /// them (`doc/json_rpc_api/control.md`).
    #[test]
    fn a_client_that_comes_goes_or_changes_concerns_the_care() {
        let said = |method: &str| json!({"jsonrpc": "2.0", "method": method, "params": {}});
        for method in [
            "Client.OnConnect",
            "Client.OnDisconnect",
            "Client.OnLatencyChanged",
            "Server.OnUpdate",
        ] {
            assert!(concerns_clients(&said(method)), "{method}");
        }
        for method in ["Client.OnVolumeChanged", "Group.OnMute", "Stream.OnUpdate"] {
            assert!(!concerns_clients(&said(method)), "{method}");
        }
        assert!(concerns_clients(&one_group(false, (35, false))));
        assert!(!concerns_clients(
            &json!({"id": 3, "result": {"latency": 10}})
        ));
    }

    /// A `Server.GetStatus` response: `geb-bt` in one group with the kitchen and the hall.
    fn one_group(group_muted: bool, bt: (u8, bool)) -> serde_json::Value {
        let client = |id: &str, (percent, muted): (u8, bool)| {
            json!({"id": id, "connected": true,
                   "config": {"volume": {"percent": percent, "muted": muted}}})
        };
        let clients = [
            client("geb-bt", bt),
            client("kitchen", (40, false)),
            client("hall", (50, true)),
        ];
        let groups = json!([
            {"id": "other", "muted": true, "clients": [client("attic", (60, false))]},
            {"id": "ours", "muted": group_muted, "clients": clients},
        ]);
        json!({"result": {"server": {"groups": groups}}})
    }

    #[test]
    fn a_client_is_muted_with_its_group() {
        let read = |group, bt| volume_from_status(&one_group(group, bt), "geb-bt");
        assert_eq!(read(false, (35, false)), Some((35, false)));
        assert_eq!(read(false, (35, true)), Some((35, true)));
        assert_eq!(read(true, (35, false)), Some((35, true)));
        let status = one_group(false, (35, false));
        assert_eq!(volume_from_status(&status, "attic"), Some((60, true)));
        assert_eq!(volume_from_status(&status, "nobody"), None);
        // Without the field, as snapserver never sends it.
        let bare = json!({"result": {"server": {"groups": [{"clients": [
            {"id": "geb-bt", "config": {"volume": {"percent": 35}}}]}]}}});
        assert_eq!(volume_from_status(&bare, "geb-bt"), Some((35, false)));
    }

    /// A call to prayer must be heard although somebody has muted the group, but not in the rooms
    /// that were silent before.
    #[tokio::test]
    async fn unmuting_a_client_unmutes_its_group_and_nobody_else() {
        // Sets `geb-bt` to 70 %; `fails`: this method has no answer.
        let set = |group_muted, muted, fails: &'static str| async move {
            let sent = parking_lot::Mutex::new(Vec::new());
            let call = |method: &'static str, params: Option<serde_json::Value>| {
                sent.lock()
                    .push(format!("{method} {}", params.unwrap_or_default()));
                std::future::ready((method != fails).then(|| match method {
                    "Server.GetStatus" => one_group(group_muted, (70, muted)),
                    _ => json!({"result": {}}),
                }))
            };
            let done = set_volume_through(call, "geb-bt", 70, muted).await;
            (done, sent.into_inner())
        };
        let volume = |id: &str, percent: u8, muted: bool| {
            let volume = json!({"muted": muted, "percent": percent});
            format!("Client.SetVolume {}", json!({"id": id, "volume": volume}))
        };
        let status = "Server.GetStatus null".to_string();
        let unmute = format!("Group.SetMute {}", json!({"id": "ours", "mute": false}));
        let ours = volume("geb-bt", 70, false);

        let all = vec![
            ours.clone(),
            status.clone(),
            unmute.clone(),
            volume("kitchen", 40, true),
        ];
        assert_eq!(set(true, false, "").await, (true, all));
        let plain = vec![ours.clone(), status.clone()];
        assert_eq!(set(false, false, "").await, (true, plain.clone()));
        let silent = vec![volume("geb-bt", 70, true)];
        assert_eq!(set(true, true, "").await, (true, silent));
        // Not done as long as it may be silent: whoever asked tries again.
        let failed = set(true, false, "Client.SetVolume").await;
        assert_eq!(failed, (false, vec![ours.clone()]));
        assert_eq!(set(true, false, "Server.GetStatus").await, (false, plain));
        let failed = set(true, false, "Group.SetMute").await;
        assert_eq!(failed, (false, vec![ours, status, unmute]));
    }

    // ---- The watcher on a snapserver of the test ----

    use super::super::Chain;
    use super::duck;
    use crate::db;
    use crate::output::Level;
    use crate::test_support::TestApp;
    use std::sync::Arc;
    use tokio::io::AsyncWriteExt;

    fn l(percent: u8, muted: bool) -> Level {
        Level { percent, muted }
    }

    /// snapserver as the watcher sees it: lines go out through `to`, what it asks comes in
    /// through `from`, and `set` is every level that `geb-bt` was given.
    struct Server {
        to: tokio::net::tcp::OwnedWriteHalf,
        from: tokio::io::BufReader<tokio::net::tcp::OwnedReadHalf>,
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
            Self::refusing(app, owed, 0).await
        }

        /// The first `refusals` orders fail.
        async fn refusing(app: &TestApp, owed: Option<Level>, refusals: usize) -> Self {
            let chain = Arc::new(Chain::new(1000, false));
            *chain.take_over.lock() = owed;
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let stream = tokio::net::TcpStream::connect(listener.local_addr().unwrap());
            let (stream, own) = (stream.await.unwrap(), listener.accept().await.unwrap().0);
            let (from, to) = own.into_split();
            let set = Arc::new(parking_lot::Mutex::new(Vec::new()));
            let (state, held, noted) = (app.state.clone(), chain.clone(), set.clone());
            let watcher = tokio::spawn(async move {
                let set = |level: Level| {
                    noted.lock().push(level);
                    std::future::ready(noted.lock().len() > refusals)
                };
                let retry = Duration::from_millis(30);
                let _ = super::follow(&state, &held, stream, retry, set).await;
            });
            Self {
                to,
                from: tokio::io::BufReader::new(from),
                set,
                chain,
                watcher,
            }
        }

        /// The next request of the watcher.
        async fn asked(&mut self) -> String {
            let mut line = String::new();
            let read = tokio::io::AsyncBufReadExt::read_line(&mut self.from, &mut line);
            let limit = Duration::from_secs(10);
            tokio::time::timeout(limit, read).await.unwrap().unwrap();
            line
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

    /// Muted in the Snapcast app: the pages show it, also after the next change of the level.
    #[tokio::test]
    async fn the_mute_of_the_group_is_shown() {
        let app = TestApp::new();
        let mut server = Server::watched_by(&app, None).await;
        server.says(one_group(false, (35, false))).await;
        until("audible", || shown(&app) == (35, false)).await;
        assert!(server.asked().await.contains("Server.GetStatus"));
        let mute = json!({"id": "ours", "mute": true});
        server
            .says(json!({"jsonrpc": "2.0", "method": "Group.OnMute", "params": mute}))
            .await;
        let again = server.asked().await;
        assert!(again.contains("Server.GetStatus"), "{again}");
        server.says(one_group(true, (35, false))).await;
        until("muted", || shown(&app) == (35, true)).await;
        server.changed(20, false).await;
        until("still muted", || shown(&app) == (20, true)).await;
        let kept = || db::kv_get(&app.state.db, "local_level");
        until("kept", || kept().as_deref() == Some("32 1")).await;
        // The level of a call to prayer: its group follows, and only then is it reported.
        db::kv_set(&app.state.db, "btduck_active", "1");
        duck::note(70, false);
        server.changed(70, false).await;
        server.says(one_group(false, (70, false))).await;
        until("the call", || shown(&app) == (70, false)).await;
        assert_eq!(kept().as_deref(), Some("32 1"), "not the user's level");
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

    /// snapserver is not ready yet when the watcher comes: the level is tried again, without
    /// waiting for the speaker to connect once more. A client that it has never seen has to
    /// connect first.
    #[tokio::test]
    async fn the_level_that_is_owed_is_tried_again_after_a_failure() {
        let app = TestApp::new();
        let mut server = Server::refusing(&app, Some(l(30, true)), 2).await;
        until("first attempt", || server.set.lock().len() == 1).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(server.set.lock().len(), 1, "no such client yet");
        server.status(100, false).await;
        until("taken over", || server.chain.take_over.lock().is_none()).await;
        assert_eq!(server.set.lock().len(), 3);
    }

    /// The user chooses a level before `geb-bt` got the one that is owed: theirs holds, also after
    /// the next call to prayer, and it is the one kept for the local speaker.
    #[tokio::test]
    async fn a_level_chosen_by_hand_replaces_the_one_that_is_owed() {
        let app = TestApp::new();
        let mut server = Server::refusing(&app, Some(l(30, true)), usize::MAX).await;
        server.status(100, false).await;
        server.changed(20, false).await;
        until("nothing owed", || server.chain.take_over.lock().is_none()).await;
        until("kept", || {
            db::kv_get(&app.state.db, "local_level").as_deref() == Some("32 0")
        })
        .await;
        assert_eq!(shown(&app), (20, false));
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
