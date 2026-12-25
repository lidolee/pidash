//! What is stored: expiry, data from 0.10.1 and back, lost or repaired databases.

use axum::http::HeaderMap;
use serde::Deserialize;

use super::*;
use crate::login::account::OldAccount;
use crate::login::clients::DAY;
use crate::login::credentials::{touch_due, TOUCH_SECS};
use crate::login::stored::parse;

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

/// The icons are open and may stay in any cache, but not together with the cookie of a session.
#[tokio::test]
async fn a_renewed_cookie_ends_up_in_no_shared_cache() {
    let g = gate(RequestPolicy::default());
    let cookie = format!("{COOKIE}={}", sign_in(&g));
    const WEEK: &str = "public, max-age=604800";
    let guard = axum::middleware::from_fn_with_state(g.clone(), web::csrf_guard);
    let icons = Router::new().fallback(|| async { [(header::CACHE_CONTROL, WEEK)] });
    let icons = icons.layer(guard);
    let headers = || async {
        let mut req = wire(build_request(Method::GET, "/icons/icon-512.png", None));
        let value = cookie.parse().unwrap();
        req.headers_mut().insert(header::COOKIE, value);
        let answer = icons.clone().oneshot(req).await.unwrap();
        let h = answer.headers();
        let renewed = h.contains_key(header::SET_COOKIE);
        (h[header::CACHE_CONTROL].clone(), renewed)
    };
    assert_eq!(headers().await, (HeaderValue::from_static(WEEK), false));
    g.edit(|s| {
        s.clients[0].last_used -= TOUCH_SECS;
        Ok(())
    })
    .unwrap();
    let private = HeaderValue::from_static("private, max-age=604800");
    assert_eq!(headers().await, (private, true));
}

/// After a power failure without a hardware clock the device starts months or years in the past.
/// If that date were stored, everyone who was signed in would have to sign in again once the clock
/// is right.
#[test]
fn a_clock_in_the_past_does_not_age_a_session() {
    let (now, right) = (1_797_768_000, true);
    assert!(!touch_due(now, now + TOUCH_SECS - 1, right));
    assert!(touch_due(now, now + TOUCH_SECS, right));
    assert!(touch_due(now, now + TOUCH_SECS, !right));
    assert!(!touch_due(now, now - 100 * DAY, !right));
    // Stored while the clock was ahead: it would never expire.
    assert!(touch_due(now + 3650 * DAY, now, right));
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
            assert!(g.create(ip(1), "", WHO, "A", "en").is_err());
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
