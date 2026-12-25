//! HTTP test harness: the real router with all middleware layers on a complete `AppState`
//! with in-memory SQLite and an audio handle without an engine. No server is started; requests
//! go through `tower::ServiceExt::oneshot`.
//!
//! ```ignore
//! use crate::test_support::{request, TestApp};
//! use axum::http::{Method, StatusCode};
//!
//! #[tokio::test]
//! async fn example() {
//!     let app = TestApp::new();
//!     let (status, body) = request(&app.router, Method::GET, "/api/v1/playlists", None).await;
//!     assert_eq!(status, StatusCode::OK);
//!     assert!(body.is_array());
//!     // Prepare or check state directly: app.state.db, app.state.settings, …
//!     // Check commands to the engine: app.audio_rx.try_recv()
//! }
//! ```
//!
//! **Not isolated** are process-wide paths from the environment: handlers that use
//! `Settings::save` (`PIDASH_CONFIG`), media and cache directories (`PIDASH_MEDIA`, …) or
//! external tools (snapctl, yt-dlp, curl) still touch the real environment.
//! SSE endpoints (`/api/v1/audio/events`) never end, so do not read them with [`request`].

use std::collections::HashSet;
use std::net::SocketAddr;
use std::sync::Arc;

use axum::body::{to_bytes, Body};
use axum::extract::ConnectInfo;
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use axum::middleware::Next;
use axum::Router;
use parking_lot::{Mutex, RwLock};
use tokio::sync::{broadcast, mpsc::UnboundedReceiver};
use tower::ServiceExt;

use crate::audio::{self, AudioCmd};
use crate::config::Settings;
use crate::{db, plugins::Plugins, web, AppState, AudioSnapshot};

/// Host header set by [`build_request`]. It is on the test allowlist.
pub(crate) const TEST_HOST: &str = "localhost";

/// Peer address that [`build_request`] inserts as `ConnectInfo`. `host_guard` needs it; the
/// real server sets it with `into_make_service_with_connect_info`.
pub(crate) const TEST_PEER: &str = "127.0.0.1:50000";

/// Upper limit when reading response bodies in tests.
const MAX_BODY: usize = 16 * 1024 * 1024;

/// A fully wired test application.
pub(crate) struct TestApp {
    /// The production router (`crate::build_router`) with all layers.
    pub router: Router,
    /// The state the router uses, for preparing and checking.
    pub state: Arc<AppState>,
    /// Everything the handlers would have sent to the audio engine.
    pub audio_rx: UnboundedReceiver<AudioCmd>,
}

impl TestApp {
    /// Fresh app: default settings, an empty migrated in-memory database, host allowlist =
    /// [`TEST_HOST`]. Requests without credentials of their own come from the signed-in owner.
    pub(crate) fn new() -> Self {
        let (state, audio_rx) = test_state();
        TestApp {
            router: owner_router(&state),
            state,
            audio_rx,
        }
    }

    /// Like [`TestApp::new`], with every plugin switched off.
    pub(crate) fn without_plugins() -> Self {
        let db = db::open_in_memory();
        let off = |p: Arc<dyn crate::plugins::Plugin>| (p.id().to_string(), false.into());
        let off: serde_json::Map<_, _> = crate::plugins::all().into_iter().map(off).collect();
        db::kv_set(&db, "plugins", &serde_json::Value::from(off).to_string());
        Self::with_db(db)
    }

    /// Like [`TestApp::new`], on the given database.
    pub(crate) fn with_db(db: db::Db) -> Self {
        let (state, audio_rx) = test_state_with(db);
        TestApp {
            router: owner_router(&state),
            state,
            audio_rx,
        }
    }

    /// Like [`TestApp::new`], with `own` in the place of the built-in plugin of its id.
    pub(crate) fn with_plugin(own: Arc<dyn crate::plugins::Plugin>) -> Self {
        let db = db::open_in_memory();
        let all = crate::plugins::all_with(own);
        let plugins = Plugins::new(all, &db, &tools());
        Self::with_plugins(db, plugins)
    }

    /// Like [`TestApp::with_db`], with these plugins instead of the built-in ones.
    pub(crate) fn with_plugins(db: db::Db, plugins: Plugins) -> Self {
        let (state, audio_rx) = test_state_of(db, plugins);
        TestApp {
            router: owner_router(&state),
            state,
            audio_rx,
        }
    }

    /// Like [`TestApp::new`], with this speaker.
    pub(crate) fn with_output(output: Arc<dyn crate::output::Output>) -> Self {
        let (mut state, audio_rx) = test_state();
        Arc::get_mut(&mut state).expect("not shared yet").output = output;
        TestApp {
            router: owner_router(&state),
            state,
            audio_rx,
        }
    }

    /// Like [`TestApp::new`], without the plugins `off` and with a lamp service at `socket`.
    pub(crate) fn with_lamps(off: &[&str], socket: &std::path::Path) -> Self {
        let db = db::open_in_memory();
        let off: serde_json::Map<_, _> =
            off.iter().map(|p| (p.to_string(), false.into())).collect();
        db::kv_set(&db, "plugins", &serde_json::Value::from(off).to_string());
        let (mut state, audio_rx) = test_state_with(db);
        let own = Arc::get_mut(&mut state).expect("not shared yet");
        own.infra.lamp_socket = socket.into();
        TestApp {
            router: owner_router(&state),
            state,
            audio_rx,
        }
    }

    /// The router as shipped, with nobody signed in, and with the given Google client and hosts.
    pub(crate) fn with_google(google: crate::google::Google, hosts: &[&str]) -> Self {
        let (mut state, audio_rx) = test_state();
        let own = Arc::get_mut(&mut state).expect("not shared yet");
        own.infra.google = Arc::new(google);
        Self::build((state, audio_rx), hosts)
    }

    fn build(
        (state, audio_rx): (Arc<AppState>, UnboundedReceiver<AudioCmd>),
        hosts: &[&str],
    ) -> Self {
        let router = crate::build_router(state.clone(), web::HostAllow::from_hosts(hosts));
        TestApp {
            router,
            state,
            audio_rx,
        }
    }
}

/// The real router; requests without credentials of their own come from the owner: from the
/// test machine ([`TEST_PEER`]) with their session, from other addresses with an API key.
pub(crate) fn owner_router(state: &Arc<AppState>) -> Router {
    let hosts = web::HostAllow::from_hosts(&[TEST_HOST]);
    let (gate, session, key) = crate::login::tests::signed_in(state);
    let signed_in = axum::middleware::from_fn(move |mut req: Request<Body>, next: Next| {
        let here = req.extensions().get::<ConnectInfo<SocketAddr>>();
        let here = here.is_some_and(|p| p.0.ip().is_loopback());
        let h = req.headers_mut();
        if !h.contains_key(header::COOKIE) && !h.contains_key(header::AUTHORIZATION) {
            match here {
                true => h.insert(header::COOKIE, session.clone()),
                false => h.insert(header::AUTHORIZATION, key.clone()),
            };
        }
        next.run(req)
    });
    crate::router::router_with(state.clone(), hosts, gate).layer(signed_in)
}

/// What the test device has installed: everything. Its yt-dlp is `false`, which is there on every
/// machine, fails at once and never reaches out.
pub(crate) fn tools() -> crate::tools::Tools {
    crate::tools::Tools::for_test("/usr/bin/false".into(), std::env::temp_dir())
}

/// Tools that only note that they were started, one line per start in `<root>/calls`.
pub(crate) fn noting_tools(root: &std::path::Path) -> crate::tools::Tools {
    let script = format!(
        "#!/bin/sh\necho \"$0\" >> '{}/calls'\nexit 1\n",
        root.display()
    );
    for tool in ["yt-dlp", "ffmpeg", "ffprobe", "curl"] {
        write_script(&root.join(tool), &script);
    }
    crate::tools::Tools::for_test_with(root.join("yt-dlp"), root.into(), root.join("curl"))
}

pub(crate) fn calls(root: &std::path::Path) -> usize {
    let calls = std::fs::read_to_string(root.join("calls")).unwrap_or_default();
    calls.lines().count()
}

/// Runs the tasks of the plugins whose name starts with `own` for a moment, as the supervisor
/// does, and returns the names of all tasks. The others stay out: they would fetch from the web.
pub(crate) async fn run_tasks(
    app: &TestApp,
    own: &str,
    at_most: std::time::Duration,
    done: impl Fn() -> bool,
) -> Vec<&'static str> {
    let tasks = app.state.plugins.tasks(&app.state);
    let names = tasks.iter().map(|t| t.name).collect();
    let own = tasks.iter().filter(|t| t.name.starts_with(own));
    let running: Vec<_> = own.map(|t| tokio::spawn((t.start)())).collect();
    let t0 = std::time::Instant::now();
    while !done() && t0.elapsed() < at_most {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    running.iter().for_each(|task| task.abort());
    names
}

/// A complete `AppState` without side effects: default [`Settings`] (not read from disk),
/// in-memory database, audio handle without an engine thread.
pub(crate) fn test_state() -> (Arc<AppState>, UnboundedReceiver<AudioCmd>) {
    test_state_with(db::open_in_memory())
}

fn test_state_with(db: db::Db) -> (Arc<AppState>, UnboundedReceiver<AudioCmd>) {
    let plugins = Plugins::new(crate::plugins::all(), &db, &tools());
    test_state_of(db, plugins)
}

fn test_state_of(db: db::Db, plugins: Plugins) -> (Arc<AppState>, UnboundedReceiver<AudioCmd>) {
    let settings = Settings::default();
    let master = settings.volume_percent.min(100);
    let plan = Arc::new(RwLock::new(audio::AmbientPlan {
        feeds: plugins.feeds().iter().map(|(prefix, _)| *prefix).collect(),
        ..Default::default()
    }));
    audio::rebuild_plan(&db, &plan);
    let (audio, audio_rx) = audio::detached_handle();
    let (audio_tx, _) = broadcast::channel::<AudioSnapshot>(16);
    let state = Arc::new(AppState {
        settings: Arc::new(RwLock::new(settings)),
        audio,
        output: plugins
            .output()
            .unwrap_or_else(|| Arc::new(crate::output::Local::nowhere(db.clone()))),
        plugins,
        test_event: Arc::new(RwLock::new(None)),
        db,
        plan,
        now_playing: Arc::new(RwLock::new(audio::NowPlaying::default())),
        blinking: Mutex::new(HashSet::new()),
        audio_state: RwLock::new(AudioSnapshot {
            master,
            bt_percent: 0,
            bt_muted: false,
            bt_ok: false,
        }),
        audio_tx,
        last_vol_cmd: Mutex::new(None),
        infra: crate::infra::Infra::new(),
    });
    (state, audio_rx)
}

/// Moves to a place where nothing is due for a while, so that a test passes at any time of day.
/// The Friday announcements come at a fixed time of day: around them only another time zone helps.
pub(crate) fn far_from_busy(state: &Arc<AppState>) {
    let own = state.settings.read().timezone.clone();
    for zone in [&own, "Etc/GMT-8", "Etc/GMT+8"] {
        state.settings.write().timezone = zone.into();
        for lon in (-170..=170).step_by(10) {
            state.settings.write().longitude = f64::from(lon);
            let margin = crate::update::INSTALL_MARGIN;
            if state.plugins.busy_until(state, margin).is_none() {
                return;
            }
        }
    }
    panic!("busy everywhere?");
}

/// A request like one from a browser on the LAN but WITHOUT `Origin` (a non-browser client,
/// which passes the CSRF guard): `Host: localhost`, peer as `ConnectInfo`, and a `body` as
/// JSON with `Content-Type: application/json`. Add further headers (such as `Origin`) with
/// `req.headers_mut().insert(…)`, then call [`send`].
pub(crate) fn build_request(
    method: Method,
    uri: &str,
    body: Option<serde_json::Value>,
) -> Request<Body> {
    let mut b = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, TEST_HOST);
    let body = match body {
        Some(v) => {
            b = b.header(header::CONTENT_TYPE, "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    let mut req = b.body(body).expect("build test request");
    let peer: SocketAddr = TEST_PEER.parse().expect("parse TEST_PEER");
    req.extensions_mut().insert(ConnectInfo(peer));
    req
}

/// Response to a test request.
pub(crate) struct TestResponse {
    pub status: StatusCode,
    pub headers: HeaderMap,
    /// JSON body. A body that is not JSON is stored as text in `Value::String` (an empty
    /// body is `""`).
    pub body: serde_json::Value,
}

/// Sends a finished request through the router.
pub(crate) async fn send(app: &Router, req: Request<Body>) -> TestResponse {
    let resp = app
        .clone()
        .oneshot(req)
        .await
        .expect("the router is infallible");
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = to_bytes(resp.into_body(), MAX_BODY)
        .await
        .expect("read body");
    let body = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| serde_json::Value::String(String::from_utf8_lossy(&bytes).into()));
    TestResponse {
        status,
        headers,
        body,
    }
}

/// Writes an executable script that stands in for an external tool. A child process does the
/// writing: a descriptor opened for writing here would be inherited by every process another
/// test thread forks at that moment, and until that one reaches its `exec`, starting the script
/// fails with "Text file busy".
pub(crate) fn write_script(path: &std::path::Path, body: &str) {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let mut sh = Command::new("sh")
        .args(["-c", r#"cat > "$0" && chmod 755 "$0""#])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = sh.stdin.take().unwrap();
    stdin.write_all(body.as_bytes()).unwrap();
    drop(stdin);
    assert!(sh.wait().unwrap().success(), "{}", path.display());
}

/// Builds a request ([`build_request`]) and sends it; returns the status and the body (JSON,
/// or text as `Value::String`).
pub(crate) async fn request(
    app: &Router,
    method: Method,
    uri: &str,
    body: Option<serde_json::Value>,
) -> (StatusCode, serde_json::Value) {
    let r = send(app, build_request(method, uri, body)).await;
    (r.status, r.body)
}

/// Compares `actual` with the file `path` (from the root of the repository), which holds what
/// must not change by accident. `PIDASH_BLESS=1` writes the file instead.
#[track_caller]
pub(crate) fn assert_golden(path: &str, actual: &str) {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(path);
    if std::env::var("PIDASH_BLESS").is_ok_and(|v| v == "1") {
        std::fs::write(&path, actual).unwrap();
        return;
    }
    let expected = std::fs::read_to_string(&path).unwrap_or_default();
    let differs = |(i, (a, b)): (usize, (&str, &str))| {
        (a != b).then(|| format!("{}:\n  was: {a}\n  now: {b}", i + 1))
    };
    let mut lines = expected.lines().zip(actual.lines()).enumerate();
    let first = lines.find_map(differs);
    assert!(
        expected == actual,
        "{} changed ({} lines, were {}); first difference at line {}",
        path.display(),
        actual.lines().count(),
        expected.lines().count(),
        first.unwrap_or_else(|| "the end".into()),
    );
}

/// Tests of the harness itself.
/// A plugin by id, with the plugin it needs and whether its package is there.
pub(crate) struct Part(pub &'static str, pub Option<&'static str>, pub bool);

impl crate::plugins::Plugin for Part {
    fn id(&self) -> &'static str {
        self.0
    }
    fn needs(&self) -> Option<&'static str> {
        self.1
    }
    fn unavailable(&self, tools: &crate::tools::Tools) -> bool {
        !self.2 && !tools.has_ytdlp()
    }
}

pub(crate) fn parts() -> Vec<Arc<dyn crate::plugins::Plugin>> {
    vec![
        Arc::new(Part("base", None, true)),
        Arc::new(Part("child", Some("base"), true)),
        Arc::new(Part("packaged", None, false)),
        Arc::new(Part("on-top", Some("packaged"), true)),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn playlists_returns_an_empty_json_array() {
        let app = TestApp::new();
        let (status, body) = request(&app.router, Method::GET, "/api/v1/playlists", None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, json!([]));
    }

    #[tokio::test]
    async fn unknown_route_is_404_with_security_headers() {
        let app = TestApp::new();
        let r = send(
            &app.router,
            build_request(Method::GET, "/api/v1/does-not-exist", None),
        )
        .await;
        assert_eq!(r.status, StatusCode::NOT_FOUND);
        // Proves that the outer layers run.
        assert_eq!(
            r.headers.get(header::X_FRAME_OPTIONS).map(|v| v.as_bytes()),
            Some(&b"DENY"[..])
        );
    }

    #[tokio::test]
    async fn post_without_origin_and_a_valid_body_is_stored() {
        let app = TestApp::new();
        let (status, body) = request(
            &app.router,
            Method::POST,
            "/api/v1/events",
            Some(json!({
                "actor": "routine",
                "category": "desk",
                "action": "up",
                "detail": "harness"
            })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body, json!("ok"));

        // Read back through the API (end to end through the database and router).
        let (status, list) = request(&app.router, Method::GET, "/api/v1/events", None).await;
        assert_eq!(status, StatusCode::OK);
        let first = &list.as_array().expect("array")[0];
        assert_eq!(first["action"], "up");
        assert_eq!(first["source"], "ingest");
    }

    #[tokio::test]
    async fn state_and_audio_rx_are_shared_with_the_router() {
        let mut app = TestApp::new();
        // State prepared directly is visible through the API.
        assert!(db::insert_playlist(&app.state.db, "lofi", "Lofi", ""));
        let (_, body) = request(&app.router, Method::GET, "/api/v1/playlists", None).await;
        assert_eq!(body[0]["id"], "lofi");
        // Commands to the engine arrive at the receiver.
        let (status, _) = request(&app.router, Method::POST, "/api/stop", None).await;
        assert_eq!(status, StatusCode::OK);
        assert!(matches!(app.audio_rx.try_recv(), Ok(AudioCmd::Stop)));
    }

    #[tokio::test]
    async fn error_path_returns_a_json_envelope() {
        let app = TestApp::new();
        let (status, body) = request(
            &app.router,
            Method::POST,
            "/api/v1/events",
            Some(json!({ "actor": "manual", "category": "desk", "action": "up" })),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(body["error"]["message"].is_string(), "{body}");
    }

    #[tokio::test]
    async fn cross_origin_post_and_foreign_host_are_rejected() {
        let app = TestApp::new();
        let mut req = build_request(Method::POST, "/api/v1/events", Some(json!({})));
        req.headers_mut().insert(
            header::ORIGIN,
            header::HeaderValue::from_static("https://evil.example"),
        );
        assert_eq!(send(&app.router, req).await.status, StatusCode::FORBIDDEN);

        let mut req = build_request(Method::GET, "/api/v1/playlists", None);
        req.headers_mut().insert(
            header::HOST,
            header::HeaderValue::from_static("rebinding.example"),
        );
        assert_eq!(
            send(&app.router, req).await.status,
            StatusCode::MISDIRECTED_REQUEST
        );
    }
}
