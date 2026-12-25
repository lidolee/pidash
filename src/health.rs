//! Health checks and the connection to systemd.
//!
//! 1. **Startup check** ([`run`]): right after boot, network and NTP are often not ready yet. The
//!    task logs when the clock is in sync, or that it still is not when the window ends. It
//!    only observes.
//! 2. **`GET /healthz`** ([`healthz`]): 200 if the DB answers and the engine heartbeat is
//!    fresh, otherwise 503 (for external monitoring).
//! 3. **systemd** ([`sd_notify`], [`watchdog_loop`]): `READY=1` once the listener is bound,
//!    then `WATCHDOG=1` at half the watchdog interval, but **only** while the core check is
//!    healthy. If the audio engine (or the DB) hangs, the ping stops and systemd restarts the
//!    service. Without `NOTIFY_SOCKET` (dev, tests) all of this is a no-op. The unit needs
//!    `Type=notify` and `WatchdogSec=`.
//!
//! **Engine heartbeat:** [`Heartbeat`] lives in `AppState.infra.engine_beat`; the audio engine
//! calls `beat()` once per loop iteration. Before its first beat (`NoSignal`) the engine does
//! not count as hung; afterwards a silence longer than [`ENGINE_STALE`] does. A missing output
//! device is not a hang (a restart would not help): the engine keeps beating, and the device
//! shows up in `problems` (`audio-output`).

use std::os::unix::net::UnixDatagram;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use axum::extract::{Extension, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use tokio::time::Instant;

use crate::login::{Caller, Visitor};
use crate::{db, AppState};

// ---------- Engine heartbeat ----------

/// After this much silence the engine counts as hung. Large enough for legitimately blocking
/// steps of the engine (process calls have their own timeouts).
pub const ENGINE_STALE: Duration = Duration::from_secs(60);

/// Monotonic milliseconds since the first call (close to process start).
fn mono_ms() -> u64 {
    static START: OnceLock<std::time::Instant> = OnceLock::new();
    START
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_millis() as u64
}

/// Sign of life of a thread, lock-free. `0` = never beaten; otherwise monotonic ms + 1.
#[derive(Debug, Default)]
pub struct Heartbeat {
    last: AtomicU64,
}

impl Heartbeat {
    pub fn new() -> Self {
        Self::default()
    }

    /// Records a sign of life (cheap enough for every loop iteration).
    pub fn beat(&self) {
        self.last.store(mono_ms() + 1, Ordering::Relaxed);
    }

    /// Age of the last beat; `None` = never beaten.
    pub fn age(&self) -> Option<Duration> {
        self.age_at(mono_ms())
    }

    fn age_at(&self, now_ms: u64) -> Option<Duration> {
        match self.last.load(Ordering::Relaxed) {
            0 => None,
            v => Some(Duration::from_millis(now_ms.saturating_sub(v - 1))),
        }
    }
}

/// State of the engine as seen through its heartbeat.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngineHealth {
    /// The engine has never beaten (e.g. a dev build without audio): no verdict.
    NoSignal,
    Fresh,
    Stale,
}

/// Pure assessment of a heartbeat age.
pub fn engine_health(age: Option<Duration>, stale_after: Duration) -> EngineHealth {
    match age {
        None => EngineHealth::NoSignal,
        Some(a) if a <= stale_after => EngineHealth::Fresh,
        Some(_) => EngineHealth::Stale,
    }
}

/// Result of the core check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Report {
    pub db_ok: bool,
    pub engine: EngineHealth,
}

impl Report {
    /// Healthy = the DB answers and the engine is not known to hang.
    pub fn healthy(&self) -> bool {
        self.db_ok && self.engine != EngineHealth::Stale
    }
}

/// Maximum wait for the DB lock during the check. If a long write holds the lock for longer,
/// the DB is unavailable for normal operation as well.
const DB_LOCK_WAIT: Duration = Duration::from_secs(2);

/// Does the DB answer (`SELECT 1`)? Blocking: use it in `spawn_blocking`.
fn db_ping(db: &db::Db) -> bool {
    match db.try_lock_for(DB_LOCK_WAIT) {
        Some(conn) => conn
            .query_row("SELECT 1", [], |r| r.get::<_, i64>(0))
            .is_ok(),
        None => false,
    }
}

/// Core check: DB ping and engine heartbeat.
pub async fn check(state: &Arc<AppState>) -> Report {
    let db = state.db.clone();
    let db_ok = tokio::task::spawn_blocking(move || db_ping(&db))
        .await
        .unwrap_or(false);
    Report {
        db_ok,
        engine: engine_health(state.infra.engine_beat.age(), ENGINE_STALE),
    }
}

/// `GET /healthz`: 200 and JSON if the core is healthy, otherwise 503 and the same JSON.
/// Without credentials the body is a single word.
pub async fn healthz(
    State(state): State<Arc<AppState>>,
    visitor: Option<Extension<Visitor>>,
) -> Response {
    let r = check(&state).await;
    if visitor.is_some_and(|v| v.caller == Caller::Nobody) {
        return match r.healthy() {
            true => "ok".into_response(),
            false => (StatusCode::SERVICE_UNAVAILABLE, "unhealthy").into_response(),
        };
    }
    let engine = match r.engine {
        EngineHealth::NoSignal => "unknown",
        EngineHealth::Fresh => "ok",
        EngineHealth::Stale => "stale",
    };
    let body = serde_json::json!({
        "status": if r.healthy() { "ok" } else { "unhealthy" },
        "db": r.db_ok,
        "engine": engine,
        "engine_age_s": state.infra.engine_beat.age().map(|a| a.as_secs()),
    });
    let code = if r.healthy() {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    (code, Json(body)).into_response()
}

// ---------- systemd (sd_notify) ----------

/// Sends an `sd_notify` state (`READY=1`, `WATCHDOG=1`, `STOPPING=1`) to `NOTIFY_SOCKET`.
/// `Ok(false)` = not under systemd (variable missing), which is not an error. A minimal
/// implementation instead of a crate: the protocol is a single Unix datagram.
pub fn sd_notify(msg: &str) -> std::io::Result<bool> {
    let cfg = crate::env_config::global();
    let Some(path) = cfg.notify_socket() else {
        return Ok(false);
    };
    notify_to(path.to_string_lossy().as_ref(), msg)?;
    Ok(true)
}

/// Sends `msg` to the socket address `addr`: a file path or, with a leading `@`, the abstract
/// namespace (Linux).
fn notify_to(addr: &str, msg: &str) -> std::io::Result<()> {
    let sock = UnixDatagram::unbound()?;
    if let Some(name) = addr.strip_prefix('@') {
        #[cfg(target_os = "linux")]
        {
            use std::os::linux::net::SocketAddrExt;
            let a = std::os::unix::net::SocketAddr::from_abstract_name(name.as_bytes())?;
            sock.send_to_addr(msg.as_bytes(), &a)?;
            return Ok(());
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = name;
            return Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "abstract NOTIFY_SOCKET is only supported on Linux",
            ));
        }
    }
    sock.send_to(msg.as_bytes(), addr)?;
    Ok(())
}

/// Reports `READY=1` (errors are only logged: a missing notify channel must never prevent
/// the start).
pub fn notify_ready() {
    match sd_notify("READY=1") {
        Ok(true) => tracing::info!("systemd: READY=1 sent"),
        Ok(false) => {}
        Err(e) => tracing::warn!(error = %e, "systemd: READY=1 failed"),
    }
}

/// Watchdog interval from `WATCHDOG_USEC` (only if `WATCHDOG_PID` is missing or names this
/// process): half of it, as recommended by `sd_watchdog_enabled(3)`.
pub fn watchdog_interval(
    usec: Option<&str>,
    pid_env: Option<&str>,
    my_pid: u32,
) -> Option<Duration> {
    if let Some(p) = pid_env {
        if p.trim().parse::<u32>().ok() != Some(my_pid) {
            return None;
        }
    }
    let us: u64 = usec?.trim().parse().ok().filter(|u| *u > 0)?;
    Some(Duration::from_micros(us / 2))
}

/// Time until the next check. After a bad one it comes soon: a slow SD card may hold up a single
/// check, and at the usual interval the next ping would come just as the time of systemd runs out.
fn next_check(healthy: bool, every: Duration) -> Duration {
    match healthy {
        true => every,
        false => every.min(Duration::from_secs(CHECK_SECS)),
    }
}

/// Background task: pings the systemd watchdog while [`check`] reports healthy. Returns at once
/// without `WATCHDOG_USEC`. While the core is unhealthy there is no ping (logged once per
/// change), so systemd steps in.
pub async fn watchdog_loop(state: Arc<AppState>) {
    let cfg = crate::env_config::global();
    let Some(every) =
        watchdog_interval(cfg.watchdog_usec(), cfg.watchdog_pid(), std::process::id())
    else {
        return;
    };
    tracing::info!(interval_s = every.as_secs_f32(), "systemd watchdog active");
    let mut was_healthy = true;
    loop {
        let r = check(&state).await;
        if r.healthy() {
            if let Err(e) = sd_notify("WATCHDOG=1") {
                tracing::warn!(error = %e, "systemd: WATCHDOG=1 failed");
            }
            if !was_healthy {
                tracing::info!("health: healthy again, watchdog ping resumed");
            }
        } else if was_healthy {
            tracing::error!(?r, "health: core unhealthy, watchdog ping suspended");
        }
        was_healthy = r.healthy();
        tokio::time::sleep(next_check(was_healthy, every)).await;
    }
}

// ---------- Startup check ----------

/// Interval between two health checks.
const CHECK_SECS: u64 = 5;
/// The check ends after this time even if not everything is green (the last state remains as
/// a log line).
const WINDOW_SECS: u64 = 300;

/// Logs when the clock is in sync, or that it still is not after [`WINDOW_SECS`].
pub async fn run() {
    let start = Instant::now();
    while !crate::clock_trust::synced() {
        if start.elapsed() >= Duration::from_secs(WINDOW_SECS) {
            tracing::warn!("health: the clock is not in sync after {WINDOW_SECS}s");
            return;
        }
        tokio::time::sleep(Duration::from_secs(CHECK_SECS)).await;
    }
    let secs = start.elapsed().as_secs();
    tracing::info!("health: clock in sync after {secs}s");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{request, TestApp};
    use axum::http::Method;
    use serde_json::json;

    #[test]
    fn heartbeat_age_and_assessment() {
        let hb = Heartbeat::new();
        assert_eq!(hb.age_at(1_000), None);
        assert_eq!(engine_health(None, ENGINE_STALE), EngineHealth::NoSignal);
        hb.last.store(1_000 + 1, Ordering::Relaxed);
        assert_eq!(hb.age_at(1_250), Some(Duration::from_millis(250)));
        // Clock running backwards -> 0, no underflow.
        assert_eq!(hb.age_at(500), Some(Duration::ZERO));
        let s = Duration::from_secs(60);
        assert_eq!(
            engine_health(Some(Duration::from_secs(59)), s),
            EngineHealth::Fresh
        );
        assert_eq!(engine_health(Some(s), s), EngineHealth::Fresh);
        assert_eq!(
            engine_health(Some(Duration::from_secs(61)), s),
            EngineHealth::Stale
        );
    }

    #[test]
    fn real_beat_is_fresh() {
        let hb = Heartbeat::new();
        hb.beat();
        let a = hb.age().expect("set after beat()");
        assert!(a < Duration::from_secs(5));
    }

    /// systemd waits for twice the interval: one check that was held up must not use that up.
    #[test]
    fn a_short_stall_leaves_time_for_the_next_ping() {
        let every = Duration::from_secs(30);
        assert_eq!(next_check(true, every), every);
        let check = Duration::from_secs(3); // longest a check takes, at the start of the stall
        assert!(every + 2 * (check + next_check(false, every)) < 2 * every);
        let short = Duration::from_secs(2);
        assert_eq!(next_check(false, short), short);
    }

    #[test]
    fn report_health() {
        let ok = |db_ok, engine| Report { db_ok, engine }.healthy();
        assert!(ok(true, EngineHealth::NoSignal));
        assert!(ok(true, EngineHealth::Fresh));
        assert!(!ok(true, EngineHealth::Stale));
        assert!(!ok(false, EngineHealth::Fresh));
    }

    #[test]
    fn watchdog_interval_rules() {
        let me = 4242;
        assert_eq!(
            watchdog_interval(Some("30000000"), None, me),
            Some(Duration::from_secs(15))
        );
        assert_eq!(
            watchdog_interval(Some("30000000"), Some("4242"), me),
            Some(Duration::from_secs(15))
        );
        // Foreign PID, missing/invalid/zero values -> off.
        assert_eq!(watchdog_interval(Some("30000000"), Some("1"), me), None);
        assert_eq!(watchdog_interval(None, None, me), None);
        assert_eq!(watchdog_interval(Some("abc"), None, me), None);
        assert_eq!(watchdog_interval(Some("0"), None, me), None);
    }

    #[test]
    fn notify_sends_datagram_to_path_socket() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notify.sock");
        let rx = UnixDatagram::bind(&path).unwrap();
        notify_to(path.to_str().unwrap(), "READY=1").unwrap();
        let mut buf = [0u8; 64];
        let n = rx.recv(&mut buf).unwrap();
        assert_eq!(&buf[..n], b"READY=1");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn notify_sends_to_abstract_socket() {
        use std::os::linux::net::SocketAddrExt;
        let name = format!("pidash-test-{}", std::process::id());
        let addr = std::os::unix::net::SocketAddr::from_abstract_name(name.as_bytes()).unwrap();
        let rx = UnixDatagram::bind_addr(&addr).unwrap();
        notify_to(&format!("@{name}"), "WATCHDOG=1").unwrap();
        let mut buf = [0u8; 64];
        let n = rx.recv(&mut buf).unwrap();
        assert_eq!(&buf[..n], b"WATCHDOG=1");
    }

    #[test]
    fn notify_to_missing_socket_is_an_error_not_a_panic() {
        assert!(notify_to("/does/not/exist/notify.sock", "READY=1").is_err());
    }

    #[tokio::test]
    async fn healthz_is_200_when_healthy() {
        let app = TestApp::new();
        let (status, body) = request(&app.router, Method::GET, "/healthz", None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["status"], "ok");
        assert_eq!(body["db"], true);
        assert_eq!(body["engine"], "unknown");
        assert_eq!(body["engine_age_s"], json!(null));
    }

    #[tokio::test]
    async fn healthz_shows_a_fresh_beat_as_ok() {
        let app = TestApp::new();
        app.state.infra.engine_beat.beat();
        let (status, body) = request(&app.router, Method::GET, "/healthz", None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["engine"], "ok");
    }

    #[tokio::test]
    async fn healthz_is_503_when_the_db_does_not_answer() {
        let app = TestApp::new();
        // A separate thread holds the DB lock longer than DB_LOCK_WAIT: the handler then
        // reports db=false -> 503.
        let db = app.state.db.clone();
        let holder = std::thread::spawn(move || {
            let _g = db.lock();
            std::thread::sleep(DB_LOCK_WAIT + Duration::from_millis(600));
        });
        std::thread::sleep(Duration::from_millis(100));
        let (status, body) = request(&app.router, Method::GET, "/healthz", None).await;
        holder.join().unwrap();
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
        assert_eq!(body["status"], "unhealthy");
        assert_eq!(body["db"], false);
    }
}
