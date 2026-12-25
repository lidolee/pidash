//! Who may do what: every route against every kind of credentials, through the real guard.

use super::*;
use crate::behaviour_snapshots::routes::{concrete, source_routes};
use crate::login::credentials::FRESH;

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
    let calendar = include_str!("../../plugins/calendar/api.rs");
    let router = [include_str!("../../router.rs"), calendar].concat();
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
    let html = include_str!("../../../web/login.html");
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
        || path.starts_with("/api/v1/bluetooth")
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
        _ if !get && [SCREEN, LOGIN, SETUP, FORGOT, RESET].contains(&path) => 200,
        _ if page => 303,
        Screen | Frame => 403,
        _ => 401,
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

/// Without signing in PiDash shows nothing: no wall display, no files, no event stream.
#[tokio::test]
async fn nothing_is_readable_without_signing_in() {
    let (app, _fake) = new_app().await;
    let b = Browser::new(&app);
    for (path, to) in [
        ("/", "/login?screen"),
        ("/?", "/login?screen"),
        ("/?kiosk=1", "/login?screen&kiosk=1"),
        ("/?room=Living%20room", "/login?screen&room=Living%20room"),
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

/// Whoever sets up a Stream Deck or a script reads the answer: it has to say what to do.
#[tokio::test]
async fn the_401_tells_a_program_about_keys() {
    let gate = gate(RequestPolicy::default());
    add_key(&gate);
    let app = probe(&gate);
    let ask = async |name: header::HeaderName, value: &str| {
        let mut req = wire(build_request(Method::POST, STOP, None));
        req.headers_mut().insert(name, value.parse().unwrap());
        let r = send(&app, req).await;
        assert_eq!(r.status, 401, "{value}");
        let e = &r.body["error"];
        (e["code"].to_string(), e["text"].to_string())
    };
    let is = |code: &str, text: &str| (json!(code).to_string(), json!(text).to_string());
    let none = ask(header::ACCEPT, "*/*").await;
    assert_eq!(none, is("login_required", "login_or_key"));
    let wrong = ask(header::AUTHORIZATION, "Bearer wrong").await;
    assert_eq!(wrong, is("api_key_required", "key_invalid"));
    // Browsers are led to the login page, the frame around Sunrise TV asks for a new token.
    let old = ask(header::COOKIE, "pidash_device=old").await;
    assert_eq!(old, is("login_required", "login_required"));
    let frame = ask(header::AUTHORIZATION, "Bearer 7.0a1b").await;
    assert_eq!(frame.0, is("login_required", "").0);
}

/// A key from before the account, and a wrong one: the answer says so instead of "sign in".
#[tokio::test]
async fn refused_key_is_told_why() {
    let d = db::open_in_memory();
    let key = json!({"id": 1, "kind": "key", "name": "Desk", "hash": hash("desk"),
                     "created": 1, "last_used": db::now()});
    let old = json!({"enabled": false, "last_id": 1, "clients": [key]});
    db::try_kv_set(&d, KV_KEY, &old.to_string()).unwrap();
    let g = gate_on(d, RequestPolicy::default());
    let why = |secret: &str, extension: bool| {
        let mut req = wire(build_request(Method::POST, STOP, None));
        let h = req.headers_mut();
        let bearer = format!("Bearer {secret}").parse().unwrap();
        h.insert(header::AUTHORIZATION, bearer);
        if extension {
            let origin = "chrome-extension://abcdefghijklmnopabcdefghijklmnop";
            h.insert(header::ORIGIN, HeaderValue::from_static(origin));
        }
        let app = probe(&g);
        async move {
            let r = send(&app, req).await;
            (r.status.as_u16(), r.body["error"]["text"].to_string())
        }
    };
    assert_eq!(why("desk", false).await, (401, "\"create_first\"".into()));
    let code = g.setup_code().unwrap().unwrap();
    g.create(ip(7), &code, WHO, "A", "en").unwrap();
    for extension in [false, true] {
        let waits = why("desk", extension).await;
        assert_eq!(waits, (401, "\"key_waits\"".into()));
        let unknown = why("nonsense", extension).await;
        assert_eq!(unknown, (401, "\"key_invalid\"".into()));
    }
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
        g.create(ip(7), &code, WHO, "A", "en").unwrap();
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
