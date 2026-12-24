use super::*;
use axum::http::{header, StatusCode};
use axum::response::IntoResponse;
use axum::routing::get;

const ICS: &str = "BEGIN:VCALENDAR\r\nEND:VCALENDAR\r\n";

/// Only 127.0.0.1 counts as "public".
pub(in crate::plugins::calendar) const TEST: Guard = Guard {
    reach: Some(|ip| ip == IpAddr::from([127, 0, 0, 1])),
    scheme: "http",
};

/// Server on all loopback addresses; returns the port.
pub(in crate::plugins::calendar) async fn serve(app: axum::Router) -> u16 {
    let l = tokio::net::TcpListener::bind("0.0.0.0:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    port
}

#[test]
fn inputs() {
    let ok = |s: &str| match address(s) {
        Ok(u) => Ok(u.to_string()),
        Err(e) => Err(e.public_message().to_string()),
    };
    assert_eq!(
        ok(" webcal://p1.example.com/a "),
        Ok("https://p1.example.com/a".into())
    );
    assert_eq!(ok("WEBCAL://h.example/a"), Ok("https://h.example/a".into()));
    for bad in [
        "",
        "x",
        "ü€webcal",
        "http://h/a",
        "file:///etc/passwd",
        "https://u:p@h/a",
        "https://u@h/a",
        "https:///",
    ] {
        assert!(address(bad).is_err(), "{bad}");
    }
    let google = "https://calendar.google.com/calendar/";
    assert!(ok(&format!("{google}u/0/r/settings"))
        .unwrap_err()
        .contains("Secret address"));
    assert!(ok(&format!("{google}ical/x/private-1/basic.ics")).is_ok());
}

#[test]
fn home_network_and_special_ranges_are_blocked() {
    for ip in [
        "0.0.0.0",
        "10.1.2.3",
        "100.64.0.1",
        "127.0.0.1",
        "169.254.169.254",
        "172.16.0.1",
        "192.0.0.1",
        "192.168.1.1",
        "198.18.0.1",
        "224.0.0.1",
        "255.255.255.255",
        "::",
        "::1",
        "::ffff:192.168.1.1",
        "::ffff:8.8.8.8",
        "64:ff9b::c0a8:101",
        "2002:c0a8:101::1",
        "fc00::1",
        "fd12::1",
        "fe80::1",
        "ff02::1",
        "2001::1",
        "2001:db8::1",
        "3fff::1",
    ] {
        assert!(!public(ip.parse().unwrap()), "{ip}");
    }
    for ip in [
        "1.1.1.1",
        "100.128.0.1",
        "172.32.0.1",
        "64:ff9b::101:101",
        "2a00:1450:400a:800::200e",
    ] {
        assert!(public(ip.parse().unwrap()), "{ip}");
    }
    let own = ["2001:db8:1:200::5".parse().unwrap()];
    assert!(own_network("2001:db8:1:2ff::1".parse().unwrap(), &own));
    assert!(!own_network("2001:db8:1:300::1".parse().unwrap(), &own));
}

/// The URL parser already turns numeric and short notations into an address.
#[tokio::test]
async fn disguised_home_network_addresses() {
    for host in [
        "127.1",
        "2130706433",
        "0x7f.0.0.1",
        "[::1]",
        "[::ffff:10.0.0.1]",
        "localhost",
    ] {
        let got = load(&format!("https://{host}/a.ics"), PUBLIC).await;
        assert_eq!(got, Err(Error::Private), "{host}");
    }
}

#[tokio::test]
async fn redirects_are_checked_one_by_one() {
    use std::sync::atomic::{AtomicBool, Ordering};
    static REACHED: AtomicBool = AtomicBool::new(false);
    let to = |l: String| (StatusCode::FOUND, [(header::LOCATION, l)]).into_response();
    let secret = |h: axum::http::HeaderMap| async move {
        // `localhost` also resolves to ::1; only the allowed address is connected to.
        if !h[header::HOST].to_str().unwrap().starts_with("127.0.0.2") {
            return ICS;
        }
        REACHED.store(true, Ordering::SeqCst);
        ICS
    };
    let app = axum::Router::new()
        .route("/ok", get(move || async move { to("/a.ics".into()) }))
        .route("/a.ics", get(secret))
        .route("/loop", get(move || async move { to("/loop".into()) }))
        .route(
            "/file",
            get(move || async move { to("file:///etc/passwd".into()) }),
        )
        .route(
            "/home",
            get(move |h: axum::http::HeaderMap| async move {
                let host = h[header::HOST].to_str().unwrap();
                let port = host.rsplit(':').next().unwrap();
                to(format!("http://127.0.0.2:{port}/a.ics"))
            }),
        );
    let port = serve(app).await;
    let at = |p: &str| format!("http://localhost:{port}/{p}");
    assert_eq!(load(&at("ok"), TEST).await.as_deref(), Ok(ICS));
    assert_eq!(load(&at("home"), TEST).await, Err(Error::Private));
    assert!(!REACHED.load(Ordering::SeqCst), "never requested");
    assert_eq!(load(&at("loop"), TEST).await, Err(Error::NoCalendar));
    assert_eq!(load(&at("file"), TEST).await, Err(Error::NoCalendar));
    // calendars.txt: the home network is allowed, but redirects are not.
    assert_eq!(load(&at("a.ics"), TRUSTED).await.as_deref(), Ok(ICS));
    assert_eq!(load(&at("ok"), TRUSTED).await, Err(Error::Gone));
}

#[tokio::test]
async fn responses_without_a_calendar() {
    let app = axum::Router::new()
        .route("/html", get(|| async { "<html>Sign in" }))
        .route(
            "/busy",
            get(|| async { (StatusCode::SERVICE_UNAVAILABLE, [("retry-after", "7")]) }),
        )
        .route("/big", get(|| async { "x".repeat(MAX_BYTES + 1) }));
    let port = serve(app).await;
    let at = |p: &str| format!("http://127.0.0.1:{port}/{p}");
    assert_eq!(load(&at("html"), TEST).await, Err(Error::NoCalendar));
    assert_eq!(load(&at("missing"), TEST).await, Err(Error::Gone));
    assert_eq!(load(&at("big"), TEST).await, Err(Error::TooBig));
    let busy = load(&at("busy"), TEST).await;
    assert!(matches!(busy, Err(Error::Busy(_))), "{busy:?}");
    assert_eq!(
        load("http://127.0.0.1:1/a", TEST).await,
        Err(Error::Offline)
    );
}
