//! Tests of the sign-in from outside, by topic. Shared here: a guard with and without an account, and a
//! browser that keeps cookies against the real router.

mod access;
mod account;
mod calendar;
mod commands;
mod forgot;
mod own_screen;
mod screens;
mod stored;

use std::net::{IpAddr, SocketAddr};

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{header, HeaderValue, Method, Request};
use axum::Router;
use serde_json::{json, Value};
use tower::ServiceExt;

use super::account::Account;
use super::cookies::COOKIE;
use super::rules::*;
use super::secret::{hash, random_hex};
use super::stored::{write, KV_KEY, RELOAD_EVERY};
use super::*;
use crate::google::tests as fake;
use crate::google::tests::Fake;
use crate::google::CALLBACK;
use crate::test_support::{build_request, send, TestApp, TestResponse};
use crate::{plugins, web};

const USER: &str = "owner";
const PASSWORD: &str = "three colorful socks";
const WHO: (&str, &str) = (USER, PASSWORD);
const STOP: &str = "/api/stop";
const CLIENTS: &str = "/api/v1/login/clients";
const LAN_HOST: &str = "pidash.lan";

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
    let secret = g.create(peer.ip(), &code, WHO, "Test", "en").unwrap();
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

/// The body of the request that creates the account.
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

/// A request from the browser on the device's own screen.
fn on_own_screen(m: Method, path: &str) -> Request<Body> {
    let body = (m != Method::GET).then(|| json!({}));
    let mut req = build_request(m, path, body);
    let h = req.headers_mut();
    h.insert(header::HOST, HeaderValue::from_static("localhost"));
    h.insert("sec-fetch-site", HeaderValue::from_static("same-origin"));
    req
}

/// The same request, with one sign each that it does not come from there.
fn not_on_own_screen(m: Method, path: &str) -> Vec<Request<Body>> {
    let mut all = vec![wire(on_own_screen(m.clone(), path))];
    for (name, value) in [
        ("x-forwarded-for", "10.0.0.7"),
        ("x-real-ip", "10.0.0.7"),
        ("via", "1.1 proxy"),
        ("host", LAN_HOST),
        ("origin", "http://evil.example"),
        ("sec-fetch-site", "cross-site"),
        ("sec-fetch-site", "none"),
    ] {
        let mut req = on_own_screen(m.clone(), path);
        req.headers_mut().insert(name, value.parse().unwrap());
        all.push(req);
    }
    let mut program = on_own_screen(m.clone(), path);
    program.headers_mut().remove("sec-fetch-site");
    all.push(program);
    // From the network, even with the right name of the host.
    let mut far = on_own_screen(m, path);
    let peer = SocketAddr::from((ip(7), 5000));
    far.extensions_mut().insert(ConnectInfo(peer));
    all.push(far);
    all
}

fn ip(last: u8) -> IpAddr {
    [10, 0, 0, last].into()
}
