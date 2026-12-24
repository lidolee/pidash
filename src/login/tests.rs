use axum::body::Body;
use axum::http::Request;
use axum::Router;
use serde_json::{json, Value};
use tower::ServiceExt;

use super::*;
use crate::behaviour_snapshots::routes::{concrete, source_routes};
use crate::google::tests as fake;
use crate::google::tests::{Fake, ACCESS, CLIENT_ID, CLIENT_SECRET, REFRESH};
use crate::test_support::{build_request, send, TestApp, TestResponse};
use crate::{plugins, web};

const USER: &str = "owner";
const PASSWORD: &str = "three colorful socks";
const WHO: (&str, &str) = (USER, PASSWORD);
const STOP: &str = "/api/stop";
const CLIENTS: &str = "/api/v1/login/clients";
const SCREENS: &str = "/api/v1/login/screens";
const LAN_HOST: &str = "pidash.lan";

/// `(method, pattern)` of all routes found in the source, without directory services.
fn routes() -> Vec<(Method, String)> {
    source_routes()
        .iter()
        .filter_map(|l| l.split_once(' '))
        .filter(|(m, _)| *m != "SERVICE")
        .map(|(m, p)| (m.parse().unwrap(), p.to_string()))
        .collect()
}

#[test]
fn lists_name_real_addresses_and_every_page_is_protected() {
    let has = |m: Method, p: &str| routes().iter().any(|(rm, rp)| *rm == m && rp == p);
    for p in SCREEN_READS.iter().chain([&UPDATE, &CONNECT_CALENDAR]) {
        assert!(has(Method::GET, p), "{p}");
    }
    for p in SCREEN_WRITES {
        assert!(has(Method::POST, p), "{p}");
    }
    let calendar = include_str!("../plugins/calendar/api.rs");
    let router = [include_str!("../router.rs"), calendar].concat();
    let mut n = 0;
    for line in router.lines().filter(|l| l.contains(".route(\"")) {
        let path = line.split('"').nth(1).unwrap();
        if ["page_app)", "page_home", "page_start"]
            .iter()
            .any(|p| line.contains(p))
        {
            n += 1;
            assert!(is_control_page(path), "{path}");
        }
        if line.contains("get(to(") {
            assert!(is_page(path), "{path}");
        }
    }
    assert!(n >= 10);
    // Everything the sign-in page loads is open.
    let html = include_str!("../../web/login.html");
    let mut files = 0;
    for part in html.split(['"', '\'']) {
        if part.starts_with('/') && part.contains('.') {
            files += 1;
            assert!(is_open(&Method::GET, part), "{part}");
            assert!(is_open(&Method::GET, &format!("/r/abc{part}")), "{part}");
        }
    }
    assert!(files >= 3);
    for p in [
        "/",
        "/r/abc/pages/dashboard/main.js",
        "/media/a.mp4",
        "/sw.js",
        "/r/x",
    ] {
        assert!(!is_open(&Method::GET, p), "{p}");
    }
}

// ------------------------------ Matrix across all routes ------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
enum Cred {
    Nothing,
    UnknownCookie,
    Device,
    /// Signed in, but the password was entered some time ago.
    OldDevice,
    DeviceFromForeignSite,
    /// An extension gets the browser's cookies; they do not count there.
    DeviceInExtension,
    /// Sniffed and sent from another device that pretends to be a proxy.
    DeviceElsewhere,
    Screen,
    ScreenElsewhere,
    /// The frame around Sunrise TV.
    Frame,
    FrameInExtension,
    FrameElsewhere,
    Key,
    KeyInExtension,
    /// A browser's secret is not an API key.
    CookieAsKey,
    EnvToken,
}

const CREDS: &[Cred] = &[
    Cred::Nothing,
    Cred::UnknownCookie,
    Cred::Device,
    Cred::OldDevice,
    Cred::DeviceFromForeignSite,
    Cred::DeviceInExtension,
    Cred::DeviceElsewhere,
    Cred::Screen,
    Cred::ScreenElsewhere,
    Cred::Frame,
    Cred::FrameInExtension,
    Cred::FrameElsewhere,
    Cred::Key,
    Cred::KeyInExtension,
    Cred::CookieAsKey,
    Cred::EnvToken,
];

struct Secrets {
    device: String,
    old: String,
    screen: String,
    frame: String,
    key: String,
}

/// Request from a device in the home network.
fn wire_from(mut req: Request<Body>, from: IpAddr) -> Request<Body> {
    let host = HeaderValue::from_static(LAN_HOST);
    req.headers_mut().insert(header::HOST, host);
    let peer = SocketAddr::from((from, 5000));
    req.extensions_mut().insert(ConnectInfo(peer));
    req
}

fn wire(req: Request<Body>) -> Request<Body> {
    wire_from(req, ip(7))
}

fn with(cred: Cred, s: &Secrets, req: Request<Body>) -> Request<Body> {
    use Cred::*;
    let elsewhere = matches!(cred, DeviceElsewhere | ScreenElsewhere | FrameElsewhere);
    let mut req = wire_from(req, ip(if elsewhere { 66 } else { 7 }));
    let mut set = |k: &'static str, v: String| {
        req.headers_mut().insert(k, v.parse().unwrap());
    };
    let cookie = match cred {
        UnknownCookie => Some("0"),
        OldDevice => Some(s.old.as_str()),
        Device | DeviceFromForeignSite | DeviceInExtension | DeviceElsewhere => {
            Some(s.device.as_str())
        }
        Screen | ScreenElsewhere => Some(s.screen.as_str()),
        _ => None,
    };
    if let Some(c) = cookie {
        set("cookie", format!("a=b; {COOKIE}={c}"));
    }
    let bearer = match cred {
        Key | KeyInExtension => Some(s.key.as_str()),
        Frame | FrameInExtension | FrameElsewhere => Some(s.frame.as_str()),
        CookieAsKey => Some(s.device.as_str()),
        EnvToken => Some("env-token"),
        _ => None,
    };
    if let Some(b) = bearer {
        set("authorization", format!("Bearer {b}"));
    }
    match cred {
        DeviceFromForeignSite => set("origin", "https://evil.example".into()),
        DeviceInExtension | FrameInExtension | KeyInExtension => {
            set("origin", "chrome-extension://abc".into())
        }
        Device | OldDevice | Screen | Frame => set("origin", format!("http://{LAN_HOST}")),
        DeviceElsewhere => set("x-forwarded-for", "10.0.0.7".into()),
        _ => {}
    }
    req
}

/// Expected status when there is an account (200 = the handler would be reached).
fn expected(m: &Method, path: &str, cred: Cred) -> u16 {
    use Cred::*;
    let get = m == Method::GET;
    let page = get && is_page(path);
    let open = [
        "/login",
        "/login/google/callback",
        "/healthz",
        "/settings/settings.css",
        LOGIN,
        SCREEN,
    ];
    let dirs = ["/icons/", "/settings/js/", "/ext/pidash-tv/"];
    if get && (open.contains(&path) || dirs.iter().any(|d| path.starts_with(d))) {
        return 200;
    }
    let manage = path.starts_with(LOGIN)
        || path.starts_with("/login/")
        || path.starts_with("/api/v1/backup")
        || path.starts_with("/api/v1/devices")
        || path.starts_with("/api/v1/plugins")
        || path.starts_with("/api/v1/profile")
        || !get && path.starts_with("/api/v1/update/");
    let file = !path.starts_with("/api/") && !is_control_page(path) && !manage;
    let show = match get {
        true => file || SCREEN_READS.contains(&path),
        false => SCREEN_WRITES.contains(&path),
    };
    if cred == OldDevice && path == CONNECT_CALENDAR {
        return 303; // to the password prompt
    }
    let connections = path.starts_with("/api/v1/profile/connections");
    let fresh = path == SCREENS && !get
        || path.starts_with("/api/v1/login/clients/") && m == Method::POST
        || path.starts_with("/api/v1/backup/")
        || connections && [Method::POST, Method::DELETE].contains(m)
        || path == "/api/v1/profile/outlook" && m == Method::POST;
    match cred {
        Device => 200,
        OldDevice if fresh => 403,
        OldDevice => 200,
        Key | KeyInExtension | EnvToken if manage => 403,
        Key | KeyInExtension | EnvToken => 200,
        FrameInExtension if show => 200,
        DeviceInExtension | FrameInExtension => 401,
        Screen | Frame if show => 200,
        DeviceFromForeignSite if page => 200,
        DeviceFromForeignSite => 403,
        _ if !get && [SCREEN, LOGIN, SETUP].contains(&path) => 200,
        _ if page => 303,
        Screen | Frame => 403,
        _ => 401,
    }
}

/// The real guard in front of a handler that only reports "arrived": this way the ALLOWED cases of
/// all routes can be checked too, without moving lights and the desk.
fn probe(gate: &Arc<Gate>) -> Router {
    Router::new()
        .fallback(|| async { "arrived" })
        .layer(axum::middleware::from_fn_with_state(
            gate.clone(),
            web::csrf_guard,
        ))
}

async fn status(app: &Router, req: Request<Body>) -> u16 {
    app.clone().oneshot(req).await.unwrap().status().as_u16()
}

/// With an account; nobody is signed in yet.
fn gate(policy: RequestPolicy) -> Arc<Gate> {
    let g = gate_on(db::open_in_memory(), policy);
    g.edit(|s| {
        s.owner = Some(Account::new(USER, PASSWORD)?);
        Ok(())
    })
    .unwrap();
    g
}

fn gate_on(db: Db, policy: RequestPolicy) -> Arc<Gate> {
    let google = Arc::new(fake::google());
    Arc::new(Gate::new(db, Arc::new(policy), google, Box::new(|| Ok(()))))
}

/// For `test_support::owner_router`: a guard with an account, the owner's cookie on the test machine
/// and an API key.
pub(crate) fn signed_in(state: &Arc<crate::AppState>) -> (Arc<Gate>, HeaderValue, HeaderValue) {
    let g = Gate::of(state);
    let peer: SocketAddr = crate::test_support::TEST_PEER.parse().unwrap();
    let code = g.setup_code().unwrap().unwrap();
    let secret = g.create(peer.ip(), &code, WHO, "Test").unwrap();
    // Setup completed, and the history starts out empty for every test.
    crate::start::go_to(&state.db, crate::start::Step::Done, false);
    state.db.lock().execute("DELETE FROM events", []).unwrap();
    let cookie = format!("{COOKIE}={secret}").parse().unwrap();
    let key = format!("Bearer {}", add_key(&g)).parse().unwrap();
    (Arc::new(g), cookie, key)
}

fn sign_in(gate: &Gate) -> String {
    gate.sign_in(ip(7), WHO, None, "A").unwrap()
}

fn add_key(gate: &Gate) -> String {
    let secret = random_hex().unwrap();
    let add = |s: &mut Stored| s.add(Kind::Key, "Stream Deck", hash(&secret), None);
    gate.edit(add).unwrap();
    secret
}

fn secrets(gate: &Gate) -> Secrets {
    let old = sign_in(gate);
    gate.signed_in.lock().clear();
    let device = sign_in(gate);
    let (code, screen) = gate.screens.lock().begin(ip(7), Instant::now()).unwrap();
    assert!(gate.screen_confirm(ip(7), &code, "Wall").unwrap());
    let id = gate.find(&hash(&screen)).unwrap().id;
    Secrets {
        device,
        old,
        screen,
        frame: gate.frame_token(id).unwrap(),
        key: add_key(gate),
    }
}

#[tokio::test]
async fn matrix_all_routes_by_credentials() {
    let all = routes();
    assert!(all.iter().filter(|(m, _)| m != Method::GET).count() > 40);
    let on = gate(RequestPolicy::from_values(Some("env-token"), None));
    let s = secrets(&on);
    let on = probe(&on);
    for (m, pattern) in &all {
        let path = concrete(pattern);
        for cred in CREDS {
            let req = with(*cred, &s, build_request(m.clone(), &path, None));
            let want = expected(m, &path, *cred);
            assert_eq!(status(&on, req).await, want, "{m} {path} {cred:?}");
        }
    }
}

/// Whatever comes from outside always fails, no matter with which credentials and by which `cf-`
/// header it is recognized.
#[tokio::test]
async fn cloudflare_never_gets_through() {
    let off = gate_on(db::open_in_memory(), RequestPolicy::default());
    let on = gate(RequestPolicy::from_values(Some("env-token"), None));
    let s = secrets(&on);
    for (what, gate) in [("without account", &off), ("with account", &on)] {
        let app = probe(gate);
        for (m, pattern) in routes() {
            let path = concrete(&pattern);
            for marker in ["cf-ray", "cf-connecting-ip", "cf-visitor", "cf-warp-tag-id"] {
                for cred in [Cred::Nothing, Cred::Device, Cred::Key] {
                    let mut req = with(cred, &s, build_request(m.clone(), &path, None));
                    let h = req.headers_mut();
                    h.insert(marker, HeaderValue::from_static("1"));
                    let got = status(&app, req).await;
                    assert_eq!(got, 403, "{what}: {m} {path} {marker} {cred:?}");
                }
            }
        }
    }
}

/// A device in use after the update, still without an account: anyone may do what a screen may do; a
/// new device shows nothing. A key does not help in either case.
#[tokio::test]
async fn matrix_without_an_account() {
    use Cred::*;
    let token = || RequestPolicy::from_values(Some("env-token"), None);
    let running = gate_on(db::open_in_memory(), token());
    let d = db::open_in_memory();
    new_database(&d.lock()).unwrap();
    let fresh = gate_on(d, token());
    for (walls, g) in [(true, running), (false, fresh)] {
        assert_eq!(g.state(), State::Setup { walls });
        let key = add_key(&g);
        let none = || "0".to_string();
        let s = Secrets {
            device: none(),
            old: none(),
            screen: none(),
            frame: none(),
            key,
        };
        let app = probe(&g);
        for (m, pattern) in routes() {
            let path = concrete(&pattern);
            for cred in [Nothing, UnknownCookie, DeviceInExtension, Key, EnvToken] {
                let nobody = expected(&m, &path, Nothing);
                let shown = [expected(&m, &path, Screen), expected(&m, &path, Frame)];
                let want = match cred {
                    DeviceInExtension if walls && for_screens(&m, &path) => 200,
                    DeviceInExtension => expected(&m, &path, DeviceInExtension),
                    _ if walls && shown == [200, 200] => 200,
                    _ => nobody,
                };
                let req = with(cred, &s, build_request(m.clone(), &path, None));
                let got = status(&app, req).await;
                assert_eq!(got, want, "walls {walls}: {m} {path} {cred:?}");
            }
        }
    }
}

#[tokio::test]
async fn extension_allowlist_applies_in_addition() {
    let lists = [
        (None, 200),
        (Some("abc"), 200),
        (Some("other"), 403),
        (Some(""), 403),
        (Some(" , "), 403),
        (Some("*"), 403),
    ];
    for (list, want) in lists {
        let gate = gate(RequestPolicy::from_values(None, list));
        let s = secrets(&gate);
        for (cred, path) in [
            (Cred::KeyInExtension, "/api/v1/playlists"),
            (Cred::FrameInExtension, "/api/v1/sunrise/close"),
        ] {
            let req = with(cred, &s, build_request(Method::POST, path, None));
            let got = status(&probe(&gate), req).await;
            assert_eq!(got, want, "{list:?} {cred:?}");
        }
    }
}

// ------------------------------ Browser against the real router ------------------------------

/// A browser: keeps cookies like a real one.
struct Browser<'a> {
    app: &'a TestApp,
    jar: Mutex<Vec<(String, String)>>,
    /// Last octet of its address.
    from: std::cell::Cell<u8>,
}

impl<'a> Browser<'a> {
    fn new(app: &'a TestApp) -> Self {
        Self {
            app,
            jar: Mutex::default(),
            from: 7.into(),
        }
    }

    fn request(&self, m: Method, path: &str, body: Option<Value>) -> Request<Body> {
        let jar = self.jar.lock();
        let jar: Vec<_> = jar.iter().map(|(k, v)| format!("{k}={v}")).collect();
        let mut req = wire_from(build_request(m, path, body), ip(self.from.get()));
        let h = req.headers_mut();
        let ua = "Mozilla/5.0 (Windows NT 10.0) Chrome/140 Safari/537";
        h.insert(header::USER_AGENT, HeaderValue::from_static(ua));
        h.insert(header::COOKIE, jar.join("; ").parse().unwrap());
        req
    }

    async fn go(&self, m: Method, path: &str, body: Value) -> TestResponse {
        let body = (m != Method::GET).then_some(body);
        let r = send(&self.app.router, self.request(m, path, body)).await;
        for c in r.headers.get_all(header::SET_COOKIE) {
            let c = c.to_str().unwrap();
            for part in ["; Path=/", "; HttpOnly", "; SameSite="] {
                assert!(c.contains(part), "{part} is missing");
            }
            // Over http the browser would not accept it otherwise.
            assert!(!c.contains("Secure"));
            let (name, rest) = c.split_once('=').unwrap();
            let mut jar = self.jar.lock();
            jar.retain(|(k, _)| k != name);
            if !c.contains("Max-Age=0;") {
                let value = rest.split(';').next().unwrap();
                jar.push((name.into(), value.into()));
            }
        }
        r
    }

    async fn get(&self, path: &str) -> TestResponse {
        self.go(Method::GET, path, json!({})).await
    }

    async fn post(&self, path: &str, body: Value) -> TestResponse {
        self.go(Method::POST, path, body).await
    }

    fn session(&self) -> Option<String> {
        let jar = self.jar.lock();
        let hit = jar.iter().find(|(k, _)| k == "pidash_device");
        hit.map(|(_, v)| v.clone())
    }

    /// Signs in.
    async fn sign_in(&self) -> TestResponse {
        self.post(LOGIN, json!({"username": USER, "password": PASSWORD}))
            .await
    }

    /// Begins the consent to the calendar and returns what the relay page starts with.
    async fn at_relay(&self) -> HashMap<String, String> {
        let r = self.get(CONNECT_CALENDAR).await;
        assert_eq!(r.status, 303, "{}", r.body);
        let (page, given) = location(&r).split_once('#').unwrap();
        assert_eq!(page, fake::RELAY);
        let given = url::form_urlencoded::parse(given.as_bytes());
        given.into_owned().collect()
    }

    /// Like [`Self::at_relay`], lets Google agree and returns the return address.
    async fn at_google(&self, fake: &Fake) -> String {
        let given = self.at_relay().await;
        at_google(fake, &given, &given["state"])
    }

    /// The whole way; returns the result shown in the settings.
    async fn connect(&self, fake: &Fake) -> String {
        let back = self.at_google(fake).await;
        self.outcome(&back).await
    }

    async fn outcome(&self, back: &str) -> String {
        let r = self.get(back).await;
        let html = r.body.as_str().unwrap();
        let url = html.split("0;url=").nth(1).unwrap();
        let url = url
            .strip_prefix("/settings/calendars?calendar=")
            .unwrap_or(url);
        url.split('"').next().unwrap().into()
    }

    async fn screen_state(&self) -> String {
        let r = self.get(SCREEN).await;
        r.body["state"].as_str().unwrap().into()
    }
}

/// What `relay/index.html` and Google do: the PKCE verifier is bound to the address in `state`.
fn at_google(fake: &Fake, given: &HashMap<String, String>, state: &str) -> String {
    let (_, host) = state.rsplit_once('~').unwrap();
    let mut s = fake.script.lock();
    s.challenge = Some(hash(&hash(&format!("{}~{host}", given["seed"]))));
    s.claims["nonce"] = json!(given["nonce"]);
    format!("{CALLBACK}?state={state}&code=c&iss=https://accounts.google.com")
}

fn location(r: &TestResponse) -> &str {
    r.headers[header::LOCATION].to_str().unwrap()
}

/// The production router on top of the stored state `stored`.
fn app_with(google: Google, stored: impl FnOnce(&rusqlite::Connection)) -> TestApp {
    let hosts = [LAN_HOST, "127.0.0.1", "localhost"];
    let app = TestApp::with_google(google, &hosts);
    stored(&app.state.db.lock());
    // Build it again: the guard reads at startup and after that only every 2 s.
    let router = crate::build_router(app.state.clone(), web::HostAllow::from_hosts(&hosts));
    TestApp { router, ..app }
}

/// Device with an account; nobody is signed in yet.
async fn new_app() -> (TestApp, Fake) {
    let fake = Fake::start().await;
    let app = app_with(fake.google(), |conn| {
        let owner = Some(Account::new(USER, PASSWORD).unwrap());
        let s = Stored {
            enabled: true,
            owner,
            ..Stored::default()
        };
        write(conn, &s).unwrap();
    });
    (app, fake)
}

#[tokio::test]
async fn sign_in_control_sign_out() {
    let (app, _fake) = new_app().await;
    let b = Browser::new(&app);
    // In upper case it is the same name.
    let r = b
        .post(LOGIN, json!({"username": " Owner", "password": PASSWORD}))
        .await;
    assert_eq!(r.status, 204, "{}", r.body);
    assert_eq!(r.headers[header::CACHE_CONTROL], "no-store");

    let mut want = json!({"setup": false, "first_start": false, "signed_in": false, "username": null, "problem": null});
    assert_eq!(Browser::new(&app).get(LOGIN).await.body, want);
    want["signed_in"] = json!(true);
    want["username"] = json!(USER);
    assert_eq!(b.get(LOGIN).await.body, want);
    assert_eq!(b.post(STOP, json!({})).await.status, 200);
    let list = b.get(CLIENTS).await.body;
    assert_eq!(list["clients"][0]["name"], "Chrome on Windows");
    assert_eq!(list["clients"][0]["current"], true);

    // Signing out and removing oneself from the list both end the session.
    let own = format!(
        "{CLIENTS}/{}",
        list["clients"][0]["id"].as_u64().unwrap() + 1
    );
    for (m, path) in [
        (Method::POST, "/api/v1/login/logout"),
        (Method::DELETE, own.as_str()),
    ] {
        let old = b.session().unwrap();
        assert_eq!(b.go(m, path, json!({})).await.status, 204);
        assert!(b.session().is_none());
        b.jar.lock().push(("pidash_device".into(), old));
        let r = b.post(STOP, json!({})).await;
        assert_eq!(r.status, 401, "no longer valid on the server either");
        b.sign_in().await;
    }
}

/// Without signing in PiDash shows nothing: no wall display, no files, no event stream.
#[tokio::test]
async fn nothing_is_readable_without_signing_in() {
    let (app, _fake) = new_app().await;
    let b = Browser::new(&app);
    for (path, to) in [
        ("/", "/login?screen"),
        ("/listen/tv", "/login?next=/listen/tv"),
        ("/profile", "/login?next=/profile"),
        ("/settings", "/login?next=/settings"),
        ("/devices", "/login?next=/devices"),
        ("/house", "/login"),
    ] {
        let r = b.get(path).await;
        assert_eq!((r.status.as_u16(), location(&r)), (303, to), "{path}");
    }
    for path in [
        "/api/today",
        "/api/v1/audio/events",
        "/media/a.mp4",
        "/sw.js",
        UPDATE,
    ] {
        let r = b.get(path).await;
        assert_eq!(r.status, 401, "{path}");
        assert_eq!(r.headers[header::CACHE_CONTROL], "no-store");
    }
    assert_eq!(b.get("/healthz").await.body, "ok");
    // pidash-update.sh on the device: otherwise there would be no more updates.
    let mut req = build_request(Method::GET, UPDATE, None);
    let host = HeaderValue::from_static("127.0.0.1");
    req.headers_mut().insert(header::HOST, host);
    let host = web::HostAllow::from_hosts(&["127.0.0.1"]);
    let router = crate::build_router(app.state.clone(), host);
    assert_eq!(send(&router, req).await.status, 200);
}

#[tokio::test]
async fn responses_for_signed_in_users_stay_private() {
    let (app, _fake) = new_app().await;
    let b = Browser::new(&app);
    b.sign_in().await;
    for (path, want) in [
        ("/api/today", "private, no-store"),
        ("/home", "private, no-cache"),
        ("/livetv.js", "private"),
        ("/settings/logo-srf1.svg", "private, max-age"),
        (LOGIN, "private, no-store"),
    ] {
        let r = b.get(path).await;
        assert_eq!(r.status, 200, "{path}");
        let got = r.headers[header::CACHE_CONTROL].to_str().unwrap();
        assert!(got.starts_with(want), "{path}: {got}");
        assert!(!got.contains("public"), "{path}: {got}");
    }
}

fn setup(code: &str) -> Value {
    json!({"code": code, "username": USER, "password": PASSWORD})
}

/// The code as the screen on the device and `pidash setup-code` get it.
async fn code_on_device(app: &TestApp) -> TestResponse {
    let mut req = build_request(Method::GET, SETUP_CODE, None);
    let host = HeaderValue::from_static("127.0.0.1:80");
    req.headers_mut().insert(header::HOST, host);
    send(&app.router, req).await
}

/// First start: nothing works without the code from the device, and afterwards there is exactly one
/// account.
#[tokio::test]
async fn first_start_needs_the_code_from_the_device() {
    let app = app_with(fake::google(), |c| new_database(c).unwrap());
    let b = Browser::new(&app);
    assert_eq!(b.get(LOGIN).await.body["setup"], true);
    assert_eq!(location(&b.get("/").await), "/login?screen");
    assert_eq!(b.post(STOP, json!({})).await.status, 401);
    assert_eq!(b.get("/api/today").await.status, 401);
    assert_eq!(b.sign_in().await.status, 409);
    assert_eq!(b.post(SCREEN, json!({})).await.status, 409);

    // Only the device sees the code: not the network, no proxy, no foreign site.
    assert_eq!(b.get(SETUP_CODE).await.status, 401);
    for (name, value) in [
        ("x-forwarded-for", "10.0.0.7"),
        ("forwarded", "for=10.0.0.7"),
        ("x-real-ip", "10.0.0.7"),
        ("via", "1.1 proxy"),
        ("host", LAN_HOST),
        ("origin", "http://evil.example"),
        ("origin", "chrome-extension://abc"),
        ("sec-fetch-site", "cross-site"),
    ] {
        let mut req = build_request(Method::GET, SETUP_CODE, None);
        req.headers_mut().insert(name, value.parse().unwrap());
        let r = send(&app.router, req).await;
        assert!([401, 403].contains(&r.status.as_u16()), "{name}: {value}");
        assert!(r.body["code"].is_null());
    }
    let r = code_on_device(&app).await;
    assert_eq!(r.headers[header::CACHE_CONTROL], "no-store");
    let code = r.body["code"].as_str().unwrap().to_string();

    // Wrong code, bad password, foreign site.
    let r = b.post(SETUP, setup("x")).await;
    assert_eq!(
        (r.status.as_u16(), &r.body["error"]["code"]),
        (403, &json!("wrong_login"))
    );
    let mut short = setup(&code);
    short["password"] = json!("short");
    assert_eq!(b.post(SETUP, short).await.status, 400);
    let mut req = b.request(Method::POST, SETUP, Some(setup(&code)));
    let evil = HeaderValue::from_static("http://evil.example");
    req.headers_mut().insert(header::ORIGIN, evil);
    assert_eq!(send(&app.router, req).await.status, 403);
    assert_eq!(b.get(LOGIN).await.body["setup"], true);

    assert_eq!(b.post(SETUP, setup(&code)).await.status, 204);
    assert_eq!(b.get(LOGIN).await.body["username"], USER);
    assert_eq!(b.post(STOP, json!({})).await.status, 200);
    // Too late: the same code creates no second account, and there is no new one.
    let late = Browser::new(&app);
    late.from.set(8);
    assert_eq!(late.post(SETUP, setup(&code)).await.status, 409);
    assert_eq!(code_on_device(&app).await.status, 409);
    assert_eq!(late.sign_in().await.status, 204);
}

#[tokio::test]
async fn setup_code_cannot_be_guessed() {
    let g = gate_on(db::open_in_memory(), RequestPolicy::default());
    let code = g.setup_code().unwrap().unwrap();
    for from in 7..20 {
        for _ in 0..tries::PER_IP {
            let r = g.create(ip(from), "x", WHO, "A");
            assert!(matches!(r, Err(Denied::Wrong)));
        }
        let r = g.create(ip(from), &code, WHO, "A");
        assert!(matches!(r, Err(Denied::Later)), "the address is locked out");
    }
    // The owner still gets in, with the same code.
    assert_eq!(g.setup_code().unwrap().unwrap(), code);
    assert!(g.create(ip(20), &code, WHO, "A").is_ok());
}

/// The return from Google leads to the setup assistant if that is at the calendar step.
#[tokio::test]
async fn google_returns_to_the_setup_assistant() {
    use crate::start::{self, Step};
    let (app, fake) = new_app().await;
    let b = Browser::new(&app);
    b.sign_in().await;
    start::again(&app.state.db, false);
    start::go_to(&app.state.db, Step::Calendar, false);
    assert_eq!(b.connect(&fake).await, "/start?calendar=connected");
    start::go_to(&app.state.db, Step::Calendar, true);
    let back = format!("{CALLBACK}?state=x&error=access_denied");
    assert_eq!(b.outcome(&back).await, "expired", "closed: to the settings");
}

/// A device already in use: after the account comes what is missing, the old keys first.
#[tokio::test]
async fn after_the_account_comes_what_is_missing() {
    let app = app_with(fake::google(), |c| {
        let mut s = Stored::default();
        s.add(Kind::Key, "Stream Deck", hash("k"), None).unwrap();
        write(c, &s).unwrap();
    });
    let b = Browser::new(&app);
    let code = code_on_device(&app).await.body["code"].clone();
    let code = code.as_str().unwrap();
    assert_eq!(b.post(SETUP, setup(code)).await.status, 204);
    assert_eq!(location(&b.get("/home").await), "/start");
    let r = b.get("/api/v1/start").await.body;
    assert_eq!(r["step"], "keys");
    let want = ["keys", "sound", "calendar", "screens", "devices", "ready"];
    assert_eq!(r["steps"], json!(want), "the place is already set");
}

/// Two at once with the same code: one wins.
#[test]
fn concurrent_setup_creates_only_one_account() {
    let g = gate_on(db::open_in_memory(), RequestPolicy::default());
    let code = g.setup_code().unwrap().unwrap();
    let ok: usize = std::thread::scope(|s| {
        let one = |n: u8| {
            let (g, code) = (&g, &code);
            s.spawn(move || g.create(ip(n), code, WHO, "A").is_ok())
        };
        let all: Vec<_> = (1..9).map(one).collect();
        all.into_iter()
            .map(|t| usize::from(t.join().unwrap()))
            .sum()
    });
    assert_eq!((ok, g.clients().len()), (1, 1));
}

/// A device in use without an account after the update: the wall display keeps working until there is
/// an account; nobody can control it until then.
#[tokio::test]
async fn wall_displays_keep_working_after_the_update() {
    let app = app_with(fake::google(), |_| ());
    let wall = Browser::new(&app);
    assert_eq!(wall.get("/").await.status, 200);
    for path in SCREEN_READS.iter().filter(|p| !p.ends_with("/events")) {
        let r = wall.get(path).await;
        assert!(
            ![401, 403].contains(&r.status.as_u16()),
            "{path}: {}",
            r.body
        );
    }
    // The extension on the screen needs no token yet.
    let r = wall.post(FRAME, json!({})).await;
    assert_eq!((r.status.as_u16(), &r.body["token"]), (200, &Value::Null));
    for path in [
        STOP,
        SCREENS,
        "/api/v1/backup/restore",
        "/api/v1/devices/hue",
    ] {
        assert_eq!(wall.post(path, json!({})).await.status, 401, "{path}");
    }
    assert_eq!(wall.get("/api/settings").await.status, 401);
    assert_eq!(location(&wall.get("/home").await), "/login?next=/home");
    let req = wall.request(Method::GET, "/api/v1/audio/events", None);
    let events = app.router.clone().oneshot(req).await.unwrap();
    assert_eq!(events.status(), 200);

    let code = code_on_device(&app).await.body["code"].clone();
    let b = Browser::new(&app);
    b.from.set(8);
    let r = b.post(SETUP, setup(code.as_str().unwrap())).await;
    assert_eq!(r.status, 204);
    // From now on the wall display must be paired; its stream ends so that it notices.
    let body = axum::body::to_bytes(events.into_body(), 1 << 20);
    let end = tokio::time::timeout(Duration::from_secs(5), body).await;
    assert!(end.expect("stream ends").is_ok());
    assert_eq!(wall.get("/api/today").await.status, 401);
    assert_eq!(location(&wall.get("/").await), "/login?screen");
}

#[tokio::test]
async fn changing_the_password_signs_out_the_others() {
    let (app, _fake) = new_app().await;
    let (b, other) = (Browser::new(&app), Browser::new(&app));
    b.sign_in().await;
    other.sign_in().await;
    let old = b.session().unwrap();
    let path = "/api/v1/login/password";
    let body = |current: &str, new: &str| json!({"current": current, "new": new});
    let nobody = Browser::new(&app);
    let r = nobody.post(path, body(PASSWORD, "new password")).await;
    assert_eq!(r.status, 401);
    let r = b.post(path, body("wrong", "new password")).await;
    assert_eq!(r.body["error"]["code"], "wrong_login");
    assert_eq!(b.post(path, body(PASSWORD, "short")).await.status, 400);
    assert_eq!(b.session().as_ref(), Some(&old));
    let r = b.post(path, body(PASSWORD, "new password")).await;
    assert_eq!(r.status, 204);
    assert_eq!(b.post(STOP, json!({})).await.status, 200);
    assert_ne!(b.session(), Some(old));
    assert_eq!(other.post(STOP, json!({})).await.status, 401);
    assert_eq!(other.sign_in().await.status, 403, "old password");
}

/// The calendar grants no access, and the way back only leads to this device, whatever the `Host` says.
#[tokio::test]
async fn calendar_flow_starts_only_signed_in_and_on_this_device() {
    let (app, _fake) = new_app().await;
    let b = Browser::new(&app);
    assert_eq!(location(&b.get(CONNECT_CALENDAR).await), "/login");
    b.sign_in().await;
    // The guard lets a foreign IP through (port forwarding).
    let mut req = b.request(Method::GET, CONNECT_CALENDAR, None);
    let other = HeaderValue::from_static("10.0.0.66");
    req.headers_mut().insert(header::HOST, other);
    let r = send(&app.router, req).await;
    assert_eq!(location(&r), "/settings/calendars?calendar=setup");
}

#[tokio::test]
async fn flow_works_once_and_only_in_the_same_browser() {
    let (app, fake) = new_app().await;
    let b = Browser::new(&app);
    b.sign_in().await;
    let back = b.at_google(&fake).await;
    // Someone plants their return link in another browser.
    let other = Browser::new(&app);
    assert_eq!(other.outcome(&back).await, "expired");
    let wrong = back.replacen("state=", "state=0", 1);
    assert_eq!(b.outcome(&wrong).await, "expired");
    // Tampered cookie.
    let flow = |b: &Browser| {
        let jar = b.jar.lock();
        jar.iter()
            .find(|(k, _)| k == "pidash_flow")
            .unwrap()
            .clone()
    };
    let (name, value) = flow(&b);
    *other.jar.lock() = vec![(name, value.replace(LAN_HOST, "evil.example"))];
    assert_eq!(other.outcome(&back).await, "expired");
    // A wrong issuer uses up the flow without Google being asked.
    let evil = back.replace("accounts.google.com", "evil.example");
    assert_eq!(b.outcome(&evil).await, "google");
    assert!(fake.script.lock().asked.is_empty());
    let back = b.at_google(&fake).await;
    let used = flow(&b);
    assert_eq!(b.outcome(&back).await, "connected");
    b.jar.lock().push(used);
    assert_eq!(b.outcome(&back).await, "expired", "second time");
    // "Cancel" at Google.
    let back = b.at_google(&fake).await;
    let back = back.replace("code=c", "error=access_denied");
    assert_eq!(b.outcome(&back).await, "google");
}

/// Sensitive actions only work shortly after the sign-in, and only in exactly the new session.
#[tokio::test]
async fn only_the_new_session_is_fresh() {
    let gate = gate(RequestPolicy::default());
    let app = probe(&gate);
    let download = |secret: &str| {
        let mut req = build_request(Method::GET, "/api/v1/backup/download", None);
        let cookie = format!("{COOKIE}={secret}").parse().unwrap();
        req.headers_mut().insert(header::COOKIE, cookie);
        wire(req)
    };
    let first = sign_in(&gate);
    assert_eq!(status(&app, download(&first)).await, 200);
    let id = gate.clients()[0].id;
    let long_ago = Instant::now().checked_sub(FRESH).unwrap();
    gate.signed_in.lock().insert(id, long_ago);
    let r = send(&app, download(&first)).await;
    assert_eq!(r.body["error"]["code"], "reauth_required");
    // The password once more: the same session is fresh again.
    assert!(gate.confirm(ip(7), id, "wrong").is_err());
    assert_eq!(status(&app, download(&first)).await, 403);
    gate.confirm(ip(7), id, PASSWORD).unwrap();
    assert_eq!(status(&app, download(&first)).await, 200);
    // The owner signs in again in the same browser: the thief's copy is worthless.
    let second = gate.sign_in(ip(7), WHO, Some(id), "A").unwrap();
    assert_eq!(status(&app, download(&second)).await, 200);
    assert_eq!(status(&app, download(&first)).await, 401);
}

/// Nothing secret in responses, database or log.
#[tokio::test]
async fn secrets_stay_secret() {
    #[derive(Clone, Default)]
    struct Log(Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for Log {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().extend(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let log = Log::default();
    let writer = log.clone();
    // For the whole test run: set per thread only, it would miss lines whose call site another
    // test reaches first.
    let all = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(move || writer.clone())
        .finish();
    tracing::subscriber::set_global_default(all).expect("only once");
    tracing::callsite::rebuild_interest_cache();
    let (app, fake) = new_app().await;
    let b = Browser::new(&app);
    b.sign_in().await;
    let path = "/api/v1/login/confirm";
    b.post(path, json!({"password": "mistyped secret"})).await;
    assert_eq!(b.connect(&fake).await, "connected");
    let setup_gate = gate_on(db::open_in_memory(), RequestPolicy::default());
    let code = format!("\"{}\"", setup_gate.setup_code().unwrap().unwrap());
    let list = json!({"items": [{"id": "me@example.org", "summary": "Me"}]});
    let pages = [("list", 200, list), ("me@example.org", 401, json!({}))];
    for (id, status, body) in pages {
        let mut s = fake.script.lock();
        s.calendars.insert(id.into(), vec![(status, body)]);
    }
    // 401 discards the access token, and Google does not issue another one.
    plugins::calendar_tests::poll_all(&plugins::calendar_of(&app.state)).await;
    fake.script.lock().refresh_error = Some((400, "invalid_grant"));
    plugins::calendar_tests::poll_all(&plugins::calendar_of(&app.state)).await;
    let mut seen = String::new();
    for path in [
        "/api/v1/profile/connections",
        LOGIN,
        CLIENTS,
        "/api/v1/events",
        "/api/settings",
    ] {
        let r = b.get(path).await;
        assert_eq!(r.status, 200, "{path}");
        seen += &r.body.to_string();
    }
    assert!(seen.contains(r#""reconnect":true"#) && seen.contains("me@example.org"));
    {
        let conn = app.state.db.lock();
        let mut q = conn.prepare("SELECT key || value FROM kv").unwrap();
        let rows = q.query_map([], |r| r.get::<_, String>(0)).unwrap();
        rows.for_each(|r| seen += &r.unwrap());
    }
    let log = String::from_utf8(log.0.lock().clone()).unwrap();
    assert!(log.contains("not renewed"), "the log is being captured");
    let session = b.session().unwrap();
    let typed = [PASSWORD, "mistyped secret", &code];
    for secret in [CLIENT_ID, CLIENT_SECRET, REFRESH, ACCESS, &session]
        .into_iter()
        .chain(typed)
    {
        assert!(!seen.contains(secret) && !log.contains(secret), "{secret}");
    }
}

/// No device locks out another, and whoever is signed in notices nothing.
#[tokio::test]
async fn failed_attempts_lock_out_only_their_own_address() {
    let (app, _fake) = new_app().await;
    let b = Browser::new(&app);
    b.sign_in().await;
    let evil = Browser::new(&app);
    let mut said = Vec::new();
    for n in 0..tries::PER_IP {
        // Wrong name or wrong password: the same answer.
        let user = if n % 2 == 0 { USER } else { "other" };
        let password = if n % 2 == 0 { "wrong" } else { PASSWORD };
        let body = json!({"username": user, "password": password});
        let r = evil.post(LOGIN, body).await;
        assert_eq!(r.status, 403);
        said.push(r.body);
    }
    said.dedup();
    assert_eq!(said.len(), 1);
    let r = evil.sign_in().await;
    assert_eq!(
        (r.status.as_u16(), &r.body["error"]["code"]),
        (429, &json!("too_many_requests"))
    );
    assert_eq!(b.post(STOP, json!({})).await.status, 200);
    // Another address still gets in.
    let other = Browser::new(&app);
    other.from.set(9);
    assert_eq!(other.sign_in().await.status, 204);
}

/// Connecting needs both permissions and a browser that is still signed in.
#[tokio::test]
async fn calendar_needs_a_session_and_both_permissions() {
    let (app, fake) = new_app().await;
    let b = Browser::new(&app);
    b.sign_in().await;
    let list = || async { b.get(CONNECTIONS).await.body };
    assert_eq!(list().await["google"], true);
    let scope = std::mem::take(&mut fake.script.lock().scope);
    assert_eq!(b.connect(&fake).await, "denied");
    fake.script.lock().scope = scope;
    assert_eq!(list().await["connections"], json!([]));
    // Signed out in the meantime.
    let back = b.at_google(&fake).await;
    let asked = fake.script.lock().asked.len();
    b.post("/api/v1/login/logout", json!({})).await;
    assert_eq!(b.outcome(&back).await, "not_allowed");
    assert_eq!(fake.script.lock().asked.len(), asked);
    assert!(b.session().is_none(), "Google signs nobody in");
    b.sign_in().await;
    assert_eq!(b.connect(&fake).await, "connected");
    let one = list().await["connections"][0].clone();
    assert_eq!(
        (&one["provider"], &one["kind"]),
        (&json!("google"), &json!("account"))
    );
    let path = format!("{CONNECTIONS}/{}", one["id"].as_str().unwrap());
    let gone = b.go(Method::DELETE, &path, json!({})).await;
    assert_eq!(gone.body["revoked"], true);
    assert_eq!(list().await["connections"], json!([]));
}

#[tokio::test]
async fn key_works_as_bearer_and_as_basic_password() {
    let gate = gate(RequestPolicy::default());
    let key = add_key(&gate);
    let app = probe(&gate);
    let with = |v: String| {
        let mut req = wire(build_request(Method::POST, STOP, None));
        let v = v.parse().unwrap();
        req.headers_mut().insert(header::AUTHORIZATION, v);
        status(&app, req)
    };
    let basic = |text: &str| {
        const ABC: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let enc = text.as_bytes().chunks(3).flat_map(|c| {
            let n = c.iter().fold(0u32, |n, b| n << 8 | u32::from(*b)) << (8 * (3 - c.len()));
            (0..4).map(move |i| match i <= c.len() {
                true => char::from(ABC[(n >> (18 - 6 * i) & 63) as usize]),
                false => '=',
            })
        });
        format!("Basic {}", enc.collect::<String>())
    };
    assert_eq!(basic("deck:x"), "Basic ZGVjazp4");
    assert_eq!(with(format!("Bearer {key}")).await, 200);
    assert_eq!(with(basic(&format!("deck:{key}"))).await, 200);
    assert_eq!(with(basic(&format!("{key}:deck"))).await, 401);
    assert_eq!(with("Basic !!!".into()).await, 401);
}

// ------------------------------ Screens ------------------------------

#[tokio::test]
async fn screen_pair_display_remove() {
    let (app, _fake) = new_app().await;
    let (wall, b) = (Browser::new(&app), Browser::new(&app));
    b.sign_in().await;
    assert_eq!(wall.screen_state().await, "expired");
    let r = wall.post(SCREEN, json!({})).await;
    let code = r.body["code"].as_str().unwrap().to_string();
    let left = r.body["expires"].as_i64().unwrap() - db::now();
    assert!((595..=601).contains(&left));
    assert_eq!(wall.screen_state().await, "waiting");
    assert_eq!(wall.get("/api/today").await.status, 401);
    // The assistant learns that one is waiting, but not the code; the screen learns nothing.
    assert_eq!(b.get(SCREENS).await.body, json!({"waiting": 1}));
    assert_eq!(wall.get(SCREENS).await.status, 401);

    let confirm = |code: &str| {
        let body = json!({"code": code, "name": "Café"});
        b.go(Method::POST, SCREENS, body)
    };
    assert_eq!(confirm("x").await.status, 404);
    let own = wall.post(SCREENS, json!({"code": code, "name": "x"})).await;
    assert_eq!(own.status, 401);
    assert_eq!(confirm(&code).await.status, 204);
    assert_eq!(confirm(&code).await.status, 404, "only once");
    assert_eq!(b.get(SCREENS).await.body, json!({"waiting": 0}));
    // Knowing just the code gains nothing.
    assert_eq!(Browser::new(&app).screen_state().await, "expired");
    assert_eq!(wall.screen_state().await, "ok");
    assert_eq!(wall.get("/api/today").await.status, 200);
    assert_eq!(wall.get("/").await.status, 200);
    assert_eq!(wall.post(STOP, json!({})).await.status, 403);
    assert_eq!(location(&wall.get("/home").await), "/login?next=/home");
    assert_eq!(wall.get(LOGIN).await.body["signed_in"], false);

    // As a frame on sunrisetv.ch: the cookie is missing there, the extension supplies the token.
    let r = wall.post(FRAME, json!({})).await;
    let frame = r.body["token"].as_str().unwrap().to_string();
    let framed = |path: &str, frame: &str| {
        let mut req = wire(build_request(Method::GET, path, None));
        let h = req.headers_mut();
        let site = HeaderValue::from_static("cross-site");
        h.insert("sec-fetch-site", site);
        let v = format!("Bearer {frame}").parse().unwrap();
        h.insert(header::AUTHORIZATION, v);
        send(&app.router, req)
    };
    assert_eq!(framed("/?sunrise=1", &frame).await.status, 200);
    let other = frame.replacen('.', "0.", 1);
    for wrong in ["", "1.", ".", &frame[..frame.len() - 1], &other] {
        assert_eq!(framed("/?sunrise=1", wrong).await.status, 303, "{wrong}");
    }

    // Removed: the open event stream ends as well.
    let req = wall.request(Method::GET, "/api/v1/audio/events", None);
    let events = app.router.clone().oneshot(req).await.unwrap();
    assert_eq!(events.status(), 200);
    let list = b.get(CLIENTS).await.body;
    let c = &list["clients"][1];
    assert_eq!((&c["kind"], &c["name"]), (&json!("screen"), &json!("Café")));
    let path = format!("{CLIENTS}/{}", c["id"]);
    let r = b.go(Method::DELETE, &path, json!({})).await;
    assert_eq!(r.status, 204);
    assert!(b.session().is_some(), "only the screen is gone");
    assert_eq!(wall.get("/api/today").await.status, 401);
    let r = framed("/?sunrise=1", &frame).await;
    assert_eq!(r.status, 303, "ends with the session");
    let body = axum::body::to_bytes(events.into_body(), 1 << 20);
    let end = tokio::time::timeout(Duration::from_secs(5), body).await;
    assert!(end.expect("stream ends").is_ok());
}

#[tokio::test]
async fn screen_codes_cannot_be_guessed() {
    let (app, _fake) = new_app().await;
    let b = Browser::new(&app);
    b.sign_in().await;
    let r = Browser::new(&app).post(SCREEN, json!({})).await;
    for _ in 0..tries::PER_IP {
        let r = b.post(SCREENS, json!({"code": ""})).await;
        assert_eq!(r.status, 404);
    }
    let right = json!({"code": r.body["code"]});
    assert_eq!(b.post(SCREENS, right).await.status, 429);
}

// ------------------------------ Individual rules ------------------------------

fn ip(last: u8) -> IpAddr {
    [10, 0, 0, last].into()
}

#[test]
fn sessions_expire_on_the_server_too() {
    let g = gate(RequestPolicy::default());
    let s = secrets(&g);
    let age = |created: i64, used: i64| {
        g.edit(|s| {
            for c in s.clients.iter_mut().chain(&mut s.screens) {
                c.created = db::now() - created * DAY;
                c.last_used = db::now() - used * DAY;
            }
            Ok(())
        })
        .unwrap();
        [&s.device, &s.screen, &s.key].map(|x| g.find(&hash(x)).is_some())
    };
    assert_eq!(age(399, 1), [true, true, true]);
    assert_eq!(age(401, 1), [false, true, true]);
    assert_eq!(age(91, 91), [false, true, true]);
    assert_eq!(age(500, 401), [false, false, true]);
}

#[test]
fn last_use_is_written_rarely_and_renews_the_cookie() {
    let g = gate(RequestPolicy::default());
    let cookie = format!("{COOKIE}={}", sign_in(&g));
    let h = HeaderMap::from_iter([(header::COOKIE, cookie.parse().unwrap())]);
    let renew = || g.browser(ip(7), &h).unwrap().renew;
    assert!(renew().is_none(), "used just now");
    g.edit(|s| {
        s.clients[0].last_used -= TOUCH_SECS;
        Ok(())
    })
    .unwrap();
    assert!(renew().is_some());
    assert!(renew().is_none(), "only once per hour");
    let saved = parse(db::kv_get(&g.db, KV_KEY)).unwrap();
    assert!(db::now() - saved.clients[0].last_used < 60);
}

/// State written by 0.10.1 with an account, a browser and a key.
fn from_0_10_1() -> Db {
    let client = |id: u32, kind: &str, secret: &str| {
        json!({"id": id, "kind": kind, "name": kind, "hash": hash(secret),
               "created": 1, "last_used": db::now()})
    };
    let old = json!({
        "enabled": true, "last_id": 2,
        "account": OldAccount::for_tests(USER, PASSWORD),
        "clients": [client(1, "device", "browser"), client(2, "key", "deck")],
    });
    let d = db::open_in_memory();
    db::try_kv_set(&d, KV_KEY, &old.to_string()).unwrap();
    d
}

/// Upgrade: the account from 0.10.1 stays valid, without the second factor; the first sign-in stores the
/// password as Argon2id.
#[test]
fn account_from_0_10_1_stays_valid() {
    let d = from_0_10_1();
    let g = gate_on(d.clone(), RequestPolicy::default());
    assert_eq!(
        (g.state(), g.user().as_deref()),
        (State::Account, Some(USER))
    );
    assert!(g.find(&hash("deck")).is_some());
    // Browsers sign in again: their session has no address.
    assert!(g.find(&hash("browser")).is_none());
    let wrong = g.sign_in(ip(7), (USER, "wrong"), None, "A");
    assert!(matches!(wrong, Err(Denied::Wrong)));
    assert!(g.sign_in(ip(7), ("other", PASSWORD), None, "A").is_err());
    let raw = db::kv_get(&d, KV_KEY).unwrap();
    assert!(raw.contains(r#""account""#), "still as written by 0.10.1");
    let device = sign_in(&g);
    let raw = db::kv_get(&d, KV_KEY).unwrap();
    assert!(!raw.contains(r#""account""#));
    // After a restart, too.
    let g = gate_on(d, RequestPolicy::default());
    assert!(g.find(&hash(&device)).is_some() && g.find(&hash("deck")).is_some());
    sign_in(&g);
}

/// The account was created under 0.10.1: keys that may be older wait for the owner once. The answer
/// also holds after restarts, and newer keys stay valid without being asked about.
#[test]
fn keys_older_than_the_0_10_1_account_wait_once() {
    let client = |id: u32, kind: &str| {
        json!({"id": id, "kind": kind, "name": kind, "hash": hash(&id.to_string()),
               "created": 1, "last_used": db::now()})
    };
    let waiting = |g: &Gate| -> Vec<u32> {
        let all = g.clients().into_iter();
        all.filter(|c| c.undecided).map(|c| c.id).collect()
    };
    let start = |d: &Db| gate_on(d.clone(), RequestPolicy::default());
    let old = |clients: Vec<Value>| {
        let d = db::open_in_memory();
        let v = json!({"enabled": true, "last_id": 9, "clients": clients,
                       "account": OldAccount::for_tests(USER, PASSWORD)});
        db::try_kv_set(&d, KV_KEY, &v.to_string()).unwrap();
        d
    };
    let keys = || vec![client(2, "key"), client(4, "key"), client(6, "key")];
    // Without a browser there is no reference.
    assert_eq!(waiting(&start(&old(keys()))), [2, 4, 6]);

    let with_browsers = || [keys(), vec![client(7, "device"), client(5, "device")]].concat();
    let d = old(with_browsers());
    assert_eq!(waiting(&start(&d)), [2, 4]);
    let g = start(&d);
    assert_eq!(waiting(&g), [2, 4], "not answered yet");
    let ok = |g: &Gate, id| g.valid(Caller::Key(id));
    assert!(!ok(&g, 2) && !ok(&g, 4) && ok(&g, 6));
    sign_in(&g);
    g.keep(2).unwrap();
    let new = add_key(&g);
    for _ in 0..2 {
        let g = start(&d);
        assert_eq!(waiting(&g), [4]);
        assert!(ok(&g, 2) && ok(&g, 6) && g.find(&hash(&new)).is_some());
        g.edit(|_| Ok(())).unwrap();
    }

    // `pidash key add` runs before the first start: the old browsers still count.
    let dir = std::env::temp_dir().join(format!("pidash-keys-{}", random_hex().unwrap()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("broker.db");
    {
        let raw = db::kv_get(&old(with_browsers()), KV_KEY).unwrap();
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute("CREATE TABLE kv(key TEXT PRIMARY KEY, value TEXT)", [])
            .unwrap();
        conn.execute("INSERT INTO kv VALUES(?1,?2)", [KV_KEY, &raw])
            .unwrap();
    }
    cli::key(&path, &["add", "New"]).unwrap();
    let list = cli::key(&path, &["list"]).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    let blocked: Vec<bool> = list.lines().map(|l| l.contains("not active")).collect();
    assert_eq!(blocked, [true, true, false, false], "{list}");
}

/// Rollback: this is how 0.10.1 read the same value.
#[test]
fn rollback_to_0_10_1_stays_locked_and_knows_the_keys() {
    #[derive(Deserialize, PartialEq)]
    #[serde(rename_all = "lowercase")]
    enum OldKind {
        Device,
        Key,
    }
    #[derive(Deserialize)]
    #[allow(dead_code)]
    struct OldClient {
        id: u32,
        kind: OldKind,
        name: String,
        hash: String,
        created: i64,
        last_used: i64,
    }
    #[derive(Deserialize)]
    #[allow(dead_code)]
    struct Old {
        enabled: bool,
        #[serde(default)]
        account: Option<Value>,
        last_id: u32,
        clients: Vec<OldClient>,
    }
    let read = |g: &Gate| -> Old {
        let raw = db::kv_get(&g.db, KV_KEY).unwrap();
        serde_json::from_str(&raw).unwrap()
    };
    let g = gate(RequestPolicy::default());
    assert!(read(&g).enabled);
    let s = secrets(&g);
    let old = read(&g);
    assert!(old.enabled && old.account.is_none());
    // Before the first sign-in it would also find its own account again.
    let g = gate_on(from_0_10_1(), RequestPolicy::default());
    add_key(&g);
    assert_eq!(read(&g).account.unwrap()["last_step"], 5);
    let keys = old.clients.iter().filter(|c| c.kind == OldKind::Key);
    assert!(keys.map(|c| &c.hash).eq([&hash(&s.key)]));
}

/// Lost or unreadable means locked, not open and not "set up again". The way out is
/// `pidash login-reset`.
#[tokio::test]
async fn lost_account_stays_locked() {
    let lost = r#"{"enabled":true,"last_id":0,"clients":[]}"#;
    for raw in ["{broken", lost] {
        let d = db::open_in_memory();
        db::try_kv_set(&d, KV_KEY, raw).unwrap();
        for start in 1..3 {
            let g = gate_on(d.clone(), RequestPolicy::default());
            assert_eq!(g.state(), State::Locked, "start {start}");
            assert!(g.setup_code().unwrap().is_none());
            assert!(g.create(ip(1), "", WHO, "A").is_err());
            assert!(g.sign_in(ip(1), WHO, None, "A").is_err());
            let app = probe(&g);
            for (m, path) in [(Method::POST, STOP), (Method::GET, "/api/today")] {
                let req = wire(build_request(m, path, None));
                assert_eq!(status(&app, req).await, 401, "{path}");
            }
        }
        assert_eq!(db::kv_get(&d, KV_KEY).as_deref(), Some(raw));
        let app = app_with(fake::google(), |conn| {
            let sql = "INSERT INTO kv(key,value) VALUES(?1,?2)";
            conn.execute(sql, [KV_KEY, raw]).unwrap();
        });
        let s = Browser::new(&app).get(LOGIN).await.body;
        assert_eq!(s["setup"], false);
        assert!(s["problem"].as_str().unwrap().contains("login-reset"));
    }
}

/// After a repair from a backup the account stays valid, but whoever was signed out stays signed out. If
/// the backup has no account, everything stays closed until there is one again.
#[test]
fn repair_keeps_the_account_and_signs_everyone_out() {
    let g = gate(RequestPolicy::default());
    let s = secrets(&g);
    after_repair(&g.db.lock()).unwrap();
    let g = gate_on(g.db.clone(), RequestPolicy::default());
    assert!(g.find(&hash(&s.device)).is_none() && g.find(&hash(&s.screen)).is_none());
    assert!(g.find(&hash(&s.key)).is_some());
    sign_in(&g);

    let d = db::open_in_memory();
    after_repair(&d.lock()).unwrap();
    let state = gate_on(d.clone(), RequestPolicy::default()).state();
    assert_eq!(state, State::Setup { walls: false });
    db::try_kv_set(&d, KV_KEY, "{broken").unwrap();
    after_repair(&d.lock()).unwrap();
    let state = gate_on(d.clone(), RequestPolicy::default()).state();
    assert_eq!(state, State::Locked);
    // Database unusable right now: do not create an account in memory.
    locked_database(&d.lock()).unwrap();
    let state = gate_on(d, RequestPolicy::default()).state();
    assert_eq!(state, State::Locked);
}

/// `pidash key …` and `pidash login-reset` in another process while the service is running.
#[tokio::test]
async fn device_commands_work_without_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("broker.db");
    assert!(cli::reset(&path).is_err(), "creates no new database");
    assert!(!path.exists());

    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "PRAGMA journal_mode=WAL; CREATE TABLE kv(key TEXT PRIMARY KEY, value TEXT NOT NULL);
         CREATE TABLE events(id INTEGER PRIMARY KEY, ts, actor, category, action, detail, result, source);",
    )
    .unwrap();
    let conn = Arc::new(Mutex::new(conn));
    let gate = gate_on(conn, RequestPolicy::default());
    gate.edit(|s| {
        s.owner = Some(Account::new(USER, PASSWORD)?);
        Ok(())
    })
    .unwrap();
    let app = probe(&gate);
    // The service checks every 2 s at most.
    let stop = |key: &str| {
        *gate.loaded.lock() = Instant::now() - RELOAD_EVERY;
        let mut req = wire(build_request(Method::POST, STOP, None));
        let v = format!("Bearer {key}").parse().unwrap();
        req.headers_mut().insert(header::AUTHORIZATION, v);
        status(&app, req)
    };
    let text = cli::key(&path, &["add", "Deck"]).unwrap();
    let key = text.lines().last().unwrap();
    assert_eq!(stop(key).await, 200);
    let list = cli::key(&path, &["list"]).unwrap();
    assert!(list.starts_with("1\tDeck\t") && !list.contains(key));
    let raw = db::kv_get(&gate.db, KV_KEY).unwrap();
    assert!(!raw.contains(key), "only the hash is kept");

    let device = sign_in(&gate);
    assert!(cli::key(&path, &["remove", "2"]).is_err(), "not a key");
    let consent = dir.path().join("calendar-accounts.json");
    std::fs::write(&consent, "x").unwrap();
    let text = cli::reset(&path).unwrap();
    assert!(text.contains("1 API key(s) removed"), "{text}");
    assert!(!consent.exists());
    assert_eq!(stop(key).await, 401, "without an account");
    assert!(gate.find(&hash(&device)).is_none());
    // The way for a new account is clear and nothing else is, not even displaying.
    assert_eq!(gate.state(), State::Setup { walls: false });
    let code = gate.setup_code().unwrap().unwrap();
    let new = ("other", "a new password");
    gate.create(ip(7), &code, new, "A").unwrap();
    assert!(gate.sign_in(ip(7), WHO, None, "A").is_err());
    assert_eq!(stop(key).await, 401, "key of the previous account");
    // From an unreadable state, too.
    db::try_kv_set(&gate.db, KV_KEY, "{broken").unwrap();
    cli::reset(&path).unwrap();
    let g = gate_on(gate.db.clone(), RequestPolicy::default());
    assert_eq!(g.state(), State::Setup { walls: false });
    // Without an account it changes nothing for wall displays in use.
    db::try_kv_set(
        &g.db,
        KV_KEY,
        r#"{"enabled":false,"last_id":0,"clients":[]}"#,
    )
    .unwrap();
    cli::key(&path, &["add", "Desk"]).unwrap();
    let text = cli::reset(&path).unwrap();
    assert!(text.contains("API keys were kept"), "{text}");
    let g = gate_on(gate.db.clone(), RequestPolicy::default());
    assert_eq!(g.state(), State::Setup { walls: true });
    assert_eq!(g.clients().len(), 1);
}

/// A device from 0.10.1 that never had an account: its key waits for the first account and then for the
/// owner. If the owner keeps it, the same key stays valid, also after a restart. While locked no key
/// works, not even `PIDASH_API_TOKEN`; open streams end.
#[tokio::test]
async fn keys_only_work_with_an_account() {
    let key = json!({"id": 1, "kind": "key", "name": "Desk", "hash": hash("desk"),
                     "created": 1, "last_used": db::now()});
    for enabled in [false, true] {
        let old = json!({"enabled": enabled, "last_id": 1, "clients": [key]});
        let d = db::open_in_memory();
        db::try_kv_set(&d, KV_KEY, &old.to_string()).unwrap();
        let policy = || RequestPolicy::from_values(Some("env-token"), None);
        let g = gate_on(d.clone(), policy());
        let app = probe(&g);
        let stop = |secret: &str| {
            let mut req = wire(build_request(Method::POST, STOP, None));
            let v = format!("Bearer {secret}").parse().unwrap();
            req.headers_mut().insert(header::AUTHORIZATION, v);
            status(&app, req)
        };
        assert_eq!((stop("desk").await, stop("env-token").await), (401, 401));
        assert!(!g.valid(Caller::Key(1)) && !g.valid(Caller::EnvToken));
        if enabled {
            assert_eq!(g.state(), State::Locked);
            continue;
        }
        let code = g.setup_code().unwrap().unwrap();
        g.create(ip(7), &code, WHO, "A").unwrap();
        assert_eq!((stop("desk").await, stop("env-token").await), (401, 200));
        assert!(!g.valid(Caller::Key(1)) && g.valid(Caller::EnvToken));
        let new = add_key(&g);
        assert_eq!(stop(&new).await, 200, "created afterwards");
        g.keep(1).unwrap();
        assert!(g.keep(1).is_err() && g.keep(99).is_err());
        assert_eq!(stop("desk").await, 200);
        assert!(g.valid(Caller::Key(1)));
        assert!(gate_on(d, policy()).valid(Caller::Key(1)));
    }
}

/// Neither after `login-reset` nor with a new account, and not for a key either.
#[tokio::test]
async fn calendars_of_the_previous_account_are_gone() {
    let (state, _rx) = crate::test_support::test_state();
    let calendar = plugins::calendar_of(&state);
    let gate = Gate::of(&state);
    let new_account = || {
        let code = gate.setup_code().unwrap().unwrap();
        gate.create(ip(7), &code, WHO, "A").unwrap();
    };
    let seen = || {
        let cal = calendar.calendar.now.read();
        let list = cal.upcoming(chrono::Utc::now(), chrono_tz::UTC);
        let shown = list.is_some_and(|l| !l.is_empty());
        drop(cal);
        let links = state.plugins.set_up("calendar", &state);
        [shown, links]
    };
    let connect = || {
        plugins::calendar_tests::connected(&calendar, "Dentist");
        assert_eq!(seen(), [true; 2]);
    };
    new_account();
    connect();
    gate.refresh();
    assert_eq!(seen(), [true; 2]);
    // What `login-reset` writes in another process; the service notices on the next request, before
    // it answers.
    let reset = r#"{"enabled":false,"last_id":1,"clients":[],"closed":true}"#;
    db::try_kv_set(&state.db, KV_KEY, reset).unwrap();
    *gate.loaded.lock() = Instant::now() - RELOAD_EVERY;
    gate.refresh();
    assert_eq!(seen(), [false; 2], "after login-reset");
    // The database was gone, but the files next to it were not.
    connect();
    new_account();
    assert_eq!(seen(), [false; 2], "new account");
}

#[test]
fn keys_can_be_removed_on_the_device() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("broker.db");
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch("CREATE TABLE kv(key TEXT PRIMARY KEY, value TEXT NOT NULL);")
        .unwrap();
    cli::key(&path, &["add", "Deck"]).unwrap();

    cli::key(&path, &["remove", "1"]).unwrap();
    assert_eq!(cli::key(&path, &["list"]).unwrap(), "No keys.");
    let code = cli::code_text(br#"{"code":"01234567"}"#).unwrap();
    assert!(code.starts_with("Setup code: 0123 4567\n"));
    assert!(!code.contains('█'), "no QR code without an address");
    let url = br#"{"code":"01234567","url":"http://192.168.1.20/login#code=01234567"}"#;
    assert!(cli::code_text(url).unwrap().contains('█'));
    let why = cli::code_text(br#"{"error":{"message":"No."}}"#);
    assert_eq!(why.unwrap_err(), "No.");
    assert!(cli::code_text(b"").unwrap_err().contains("running"));
    assert!(cli::key(&path, &["add"]).unwrap_err().starts_with("Usage"));
}

// ------------------------------ http in the home network ------------------------------

/// The attack: someone only swaps the target address in the `state` and plants the link on the owner.
/// The code ends up with the attacker, who tries to redeem it here with their own flow (and a stolen
/// session).
#[tokio::test]
async fn attack_swapped_target_address_gains_nothing() {
    let (app, fake) = new_app().await;
    let evil = Browser::new(&app);
    evil.from.set(66);
    evil.sign_in().await;
    let given = evil.at_relay().await;
    let state = given["state"].clone();
    assert!(state.ends_with(&format!("~{LAN_HOST}")));
    let swapped = state.replace(LAN_HOST, "10.0.0.66");
    // The owner clicks all the way through, even past the wrong address being shown.
    let back = at_google(&fake, &given, &swapped);
    // The way it arrived at the attacker: the `state` is not ours.
    assert_eq!(evil.outcome(&back).await, "expired");
    assert!(fake.script.lock().asked.is_empty());
    // With the original `state`: Google rejects the code because the verifier was computed for the
    // other address.
    let back = back.replace(&swapped, &state);
    assert_eq!(evil.outcome(&back).await, "google");
    assert_eq!(fake.script.lock().asked.len(), 1);
    // Cross-check: with the real address the same way works.
    assert_eq!(evil.connect(&fake).await, "connected");
}

/// Sniffed cookies are useless from another address, including the one of the flow.
#[tokio::test]
async fn cookies_are_only_valid_from_their_address() {
    let (app, fake) = new_app().await;
    let b = Browser::new(&app);
    b.sign_in().await;
    let back = b.at_google(&fake).await;
    b.from.set(66);
    assert_eq!(b.outcome(&back).await, "expired");
    let old = b.session().unwrap();

    // New address from the router: sign in again, the old session is replaced.
    b.from.set(8);
    assert_eq!(b.post(STOP, json!({})).await.status, 401);
    assert_eq!(b.get(LOGIN).await.body["signed_in"], false);
    let r = b.get("/listen/tv").await;
    assert_eq!(location(&r), "/login?next=/listen/tv");
    b.sign_in().await;
    assert_eq!(b.post(STOP, json!({})).await.status, 200);
    let list = b.get(CLIENTS).await.body;
    assert_eq!(list["clients"].as_array().unwrap().len(), 1);
    b.from.set(7);
    *b.jar.lock() = vec![("pidash_device".into(), old)];
    assert_eq!(b.post(STOP, json!({})).await.status, 401);
}

/// The code belongs to the screen that requested it: its cookie alone pairs nothing.
#[tokio::test]
async fn pairing_is_only_valid_for_the_address_of_the_screen() {
    let (app, _fake) = new_app().await;
    let (wall, b) = (Browser::new(&app), Browser::new(&app));
    b.sign_in().await;
    wall.from.set(20);
    let code = wall.post(SCREEN, json!({})).await.body["code"].clone();
    let thief = Browser::new(&app);
    *thief.jar.lock() = wall.jar.lock().clone();
    assert_eq!(thief.screen_state().await, "expired");
    let r = b.post(SCREENS, json!({"code": code})).await;
    assert_eq!(r.status, 204);
    assert_eq!(thief.screen_state().await, "expired");
    assert_eq!(wall.screen_state().await, "ok");
    assert_eq!(wall.get("/api/today").await.status, 200);
}

/// Login CSRF: someone consents with THEIR OWN Google account and plants the return link on the owner,
/// so that the owner's device shows the attacker's calendar.
#[tokio::test]
async fn attack_foreign_google_account_cannot_be_planted() {
    let (app, fake) = new_app().await;
    let owner = Browser::new(&app);
    owner.sign_in().await;
    let list = || async { owner.get(CONNECTIONS).await.body["connections"].clone() };
    // The attacker's flow, even begun on this device; the code is real.
    let evil = Browser::new(&app);
    evil.from.set(66);
    evil.sign_in().await;
    let back = evil.at_google(&fake).await;
    assert_eq!(
        owner.outcome(&back).await,
        "expired",
        "without a flow of their own"
    );
    // Not even while the owner is connecting at that moment.
    let mine = owner.at_relay().await;
    let _ = at_google(&fake, &mine, &mine["state"]);
    assert_eq!(owner.outcome(&back).await, "expired");
    // The attacker's flow cookie is only valid from the attacker's address.
    let theirs = evil.jar.lock().clone();
    let flow = theirs.into_iter().find(|(k, _)| k == "pidash_flow");
    let own = owner.jar.lock().clone();
    owner.jar.lock().retain(|(k, _)| k != "pidash_flow");
    owner.jar.lock().extend(flow);
    assert_eq!(owner.outcome(&back).await, "expired");
    *owner.jar.lock() = own;
    assert!(fake.script.lock().asked.is_empty(), "no code was redeemed");
    // The attacker knows the owner's `state` (http can be sniffed) and only inserts their own code.
    // It belongs to the attacker's verifier and `nonce`.
    let theirs = evil.at_relay().await;
    let _ = at_google(&fake, &theirs, &theirs["state"]);
    let mixed = format!("{CALLBACK}?state={}&code=c", mine["state"]);
    assert_eq!(owner.outcome(&mixed).await, "google");
    assert_eq!(list().await, json!([]));
    // Even without PKCE it fails because of the `nonce`.
    let mine = owner.at_relay().await;
    fake.script.lock().challenge = None;
    let mixed = format!("{CALLBACK}?state={}&code=c", mine["state"]);
    assert_eq!(owner.outcome(&mixed).await, "google");
    assert_eq!(list().await, json!([]));
    // Cross-check.
    assert_eq!(owner.connect(&fake).await, "connected");
    assert_eq!(list().await.as_array().unwrap().len(), 1);
}

/// Before going to Google, PiDash asks for the password and then continues there.
#[test]
fn connecting_google_requires_a_fresh_password() {
    let gate = gate(RequestPolicy::default());
    let secret = sign_in(&gate);
    let ask = || {
        let mut req = build_request(Method::GET, CONNECT_CALENDAR, None);
        let cookie = format!("{COOKIE}={secret}").parse().unwrap();
        req.headers_mut().insert(header::COOKIE, cookie);
        gate.check(&wire(req)).err()
    };
    assert!(ask().is_none());
    gate.signed_in.lock().clear();
    let to = ask().unwrap();
    assert_eq!(
        to.headers()[header::LOCATION],
        "/login?again&next=/login/google/calendar"
    );
}

#[test]
fn unknown_command_starts_no_server() {
    let run = |a: &[&str]| super::cli::run(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>());
    assert_eq!(run(&[]), None, "without a command the server runs");
    assert_eq!(run(&["--help"]), Some(0));
    assert_eq!(run(&["--version"]), Some(0));
    assert_eq!(run(&["setupcode"]), Some(1), "typo");
}
