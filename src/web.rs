//! Web security layer: guard in front of all routes, actor hygiene, host allowlist and security
//! headers. [`crate::assets`] serves the embedded assets (ETag/Cache-Control).
//!
//! - [`csrf_guard`] only lets through whom the login knows ([`crate::login`]), and nothing that
//!   a foreign site triggered ([`crate::request::cross_origin`]).
//! - [`actor_guard`] removes `?actor=` from requests that do not come from the LAN.
//! - [`security_headers`] sets conservative headers that break nothing. There is deliberately no
//!   full `Content-Security-Policy` yet: the pages use inline scripts, which would need nonces.

use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::{
    extract::{ConnectInfo, Request, State},
    http::{header, HeaderMap, HeaderValue, StatusCode, Uri},
    middleware::Next,
    response::{IntoResponse, Response},
};
use parking_lot::Mutex;

use crate::login::{is_open, no_remote_access, Caller, Gate, Pass, Visitor};
use crate::request::{host_only, via_tunnel};

/// Guard in front of all routes; [`Gate::check`] decides. Whatever comes through a Cloudflare
/// tunnel is always rejected: PiDash is only available on the home network.
pub(crate) async fn csrf_guard(
    State(gate): State<Arc<Gate>>,
    req: Request,
    next: Next,
) -> Response {
    if via_tunnel(req.headers()) {
        return no_remote_access();
    }
    gate.refresh();
    match gate.check(&req) {
        Ok(pass) => {
            let line = req.extensions().get::<Arc<crate::listener::Line>>();
            let known = !matches!(pass.caller, Caller::Nobody | Caller::Open);
            if let (Some(line), true) = (line, known) {
                line.trust();
            }
            run(gate, pass, req, next).await
        }
        Err(mut denied) => {
            let h = denied.headers_mut();
            h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            *denied
        }
    }
}

/// Lets the request through and tells the handler who is asking.
async fn run(gate: Arc<Gate>, pass: Pass, mut req: Request, next: Next) -> Response {
    let path = req.uri().path();
    let api = path.starts_with("/api/");
    // The files of the login page are the same for everyone.
    let private = api || !is_open(req.method(), path);
    let caller = pass.caller;
    req.extensions_mut().insert(Visitor { gate, caller });
    let mut resp = next.run(req).await;
    if private {
        keep_private(resp.headers_mut(), api);
    }
    if let Some(cookie) = pass.renew {
        resp.headers_mut().append(header::SET_COOKIE, cookie);
    }
    resp
}

/// No shared cache may keep what requires credentials.
fn keep_private(headers: &mut HeaderMap, api: bool) {
    let now = headers.get(header::CACHE_CONTROL);
    let value = match now.and_then(|v| v.to_str().ok()) {
        Some(v) if v.contains("private") || v.contains("no-store") => return,
        Some(v) => format!("private, {}", v.trim_start_matches("public, ")),
        None if api => "private, no-store".into(),
        None => "private, no-cache".into(),
    };
    if let Ok(v) = HeaderValue::from_str(&value) {
        headers.insert(header::CACHE_CONTROL, v);
    }
}

// ---------- Actor hygiene ----------

/// Is the peer address a local/private (LAN) address?
fn ip_is_internal(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
        IpAddr::V6(v6) => {
            let seg0 = v6.segments()[0];
            v6.is_loopback() || (seg0 & 0xfe00) == 0xfc00 || (seg0 & 0xffc0) == 0xfe80
        }
    }
}

/// Internal client = LAN peer and not a tunnel request.
fn is_internal_client(peer: Option<IpAddr>, headers: &HeaderMap) -> bool {
    !via_tunnel(headers) && peer.is_some_and(ip_is_internal)
}

/// Removes the parameter `actor` from a query string. `None` if there was none (nothing to
/// change).
fn strip_actor_param(query: &str) -> Option<String> {
    let mut found = false;
    let kept: Vec<(String, String)> = url::form_urlencoded::parse(query.as_bytes())
        .filter(|(k, _)| {
            let is_actor = k == "actor";
            found |= is_actor;
            !is_actor
        })
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    found.then(|| {
        url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(kept)
            .finish()
    })
}

/// Builds the URI without the `actor` parameter. `None` = leave it unchanged.
fn uri_without_actor(uri: &Uri) -> Option<Uri> {
    let new_query = strip_actor_param(uri.query()?)?;
    let pq = if new_query.is_empty() {
        uri.path().to_string()
    } else {
        format!("{}?{}", uri.path(), new_query)
    };
    let mut parts = uri.clone().into_parts();
    parts.path_and_query = Some(pq.parse().ok()?);
    Uri::from_parts(parts).ok()
}

/// Middleware: the client *declares* the audit actor with `?actor=`
/// (`api::shared::declared_actor`, which also restricts it to an allowlist). That is only
/// credible for internal clients (dashboard, Stream Deck, routines on the LAN). Requests through
/// a tunnel or from a non-LAN address lose the parameter here; the handler then sees no
/// declaration and logs `external`. The actor is not actually authenticated.
pub async fn actor_guard(mut req: Request, next: Next) -> Response {
    // Only mutating methods: for GET, `actor` is a read filter (e.g.
    // `/api/v1/events?actor=routine`), not a declared originator.
    let mutating = matches!(req.method().as_str(), "POST" | "PUT" | "PATCH" | "DELETE");
    if mutating && req.uri().query().is_some() {
        let peer = req
            .extensions()
            .get::<ConnectInfo<SocketAddr>>()
            .map(|c| c.0.ip());
        if !is_internal_client(peer, req.headers()) {
            if let Some(uri) = uri_without_actor(req.uri()) {
                *req.uri_mut() = uri;
            }
        }
    }
    next.run(req).await
}

/// Sets `Cache-Control` on the assets served from disk (`/fonts`), which `ServeDir` delivers
/// without a cache header; the browser would otherwise fetch the fonts on every load. One week,
/// like icons and background. A header that is already set stays.
///
/// Stylesheets (`/fonts/*.css`) change with a release: `no-cache`, the browser asks by ETag
/// (304). Error responses get no header: a 404 for a font that the next package brings along
/// must not stay in the browser for a week.
pub async fn cache_static(req: Request, next: Next) -> Response {
    let policy = {
        let p = req.uri().path();
        if p.starts_with("/fonts/") && p.ends_with(".css") {
            Some("no-cache")
        } else if p.starts_with("/fonts/") {
            Some("public, max-age=604800")
        } else {
            None
        }
    };
    let mut resp = next.run(req).await;
    let ok = resp.status().is_success() || resp.status() == StatusCode::NOT_MODIFIED;
    if let Some(policy) = policy.filter(|_| ok) {
        resp.headers_mut()
            .entry(header::CACHE_CONTROL)
            .or_insert(HeaderValue::from_static(policy));
    }
    resp
}

/// Sets conservative security headers on every response.
pub async fn security_headers(
    State(state): State<Arc<crate::AppState>>,
    req: Request,
    next: Next,
) -> Response {
    // No page may be shown in a frame, unless a plugin names the site that frames this address.
    let frame = state.plugins.framed_by(req.uri().path(), req.uri().query());
    let mut resp = next.run(req).await;
    let h = resp.headers_mut();
    if let Some(sites) = frame {
        h.insert(header::CONTENT_SECURITY_POLICY, sites);
    } else {
        h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    }
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    resp
}

// ---------- Host allowlist ----------

/// Host header allowlist: protection against DNS rebinding.
///
/// An attacker who points a domain of their own at the device's address bypasses the same-origin
/// check (`csrf_guard`), because origin host and Host header then match. This layer therefore
/// rejects every foreign name with **421 Misdirected Request**.
///
/// Allowed are IP addresses (no domain behind them that could be redirected), `localhost`, the
/// name of this device (alone, with `.local` and with the domains announced by the router, see
/// [`SystemNames`]) and the entries of `PIDASH_ALLOWED_HOSTS`. Never `pidash.toml`: the settings
/// page must not be able to move a security boundary.
pub struct HostAllow {
    fixed: HashSet<String>,
    system: fn() -> SystemNames,
    /// Names of this device and when they were read.
    own: Mutex<(Instant, HashSet<String>)>,
}

/// What the system knows about its own name. The router assigns the domain by DHCP, so it may
/// arrive only after PiDash has started.
#[derive(Default)]
struct SystemNames {
    hostname: String,
    /// Lines from resolv.conf.
    resolv: String,
}

impl SystemNames {
    fn read() -> Self {
        let read = |p: &&str| std::fs::read_to_string(p).unwrap_or_default();
        Self {
            hostname: read(&"/proc/sys/kernel/hostname"),
            // NetworkManager and systemd-resolved do not always write it to /etc.
            resolv: [
                "/etc/resolv.conf",
                "/run/NetworkManager/resolv.conf",
                "/run/systemd/resolve/resolv.conf",
            ]
            .iter()
            .map(read)
            .collect::<Vec<_>>()
            .join("\n"),
        }
    }

    fn hosts(&self) -> HashSet<String> {
        let full = self.hostname.trim().to_ascii_lowercase();
        let short = full.split('.').next().unwrap_or("").to_string();
        if short.is_empty() {
            return HashSet::new();
        }
        let resolv = self.resolv.to_ascii_lowercase();
        let domains = resolv.lines().filter_map(|l| {
            let mut words = l.split_whitespace();
            matches!(words.next(), Some("search" | "domain")).then_some(words)
        });
        let mut hosts: HashSet<String> = domains
            .flatten()
            .chain(["local"])
            .map(|d| d.trim_matches('.'))
            .filter(|d| !d.is_empty())
            .map(|d| format!("{short}.{d}"))
            .collect();
        hosts.extend([short, full]);
        hosts
    }
}

/// Unknown names trigger a new look at the system at most this often.
const NAMES_EVERY: Duration = Duration::from_secs(10);

impl HostAllow {
    pub fn from_env() -> Arc<Self> {
        let env = crate::env_config::global();
        Arc::new(Self::new(env.allowed_hosts(), SystemNames::read))
    }

    fn new(allowed_env: Option<&str>, system: fn() -> SystemNames) -> Self {
        let list = allowed_env.unwrap_or("").split(',');
        let fixed = list.map(|h| h.trim().to_ascii_lowercase());
        HostAllow {
            fixed: fixed
                .filter(|h| !h.is_empty())
                .chain(["localhost".into()])
                .collect(),
            system,
            own: Mutex::new((Instant::now(), system().hosts())),
        }
    }

    /// Allowlist straight from a list, without system and process environment (parallel tests
    /// must not change the environment).
    #[cfg(test)]
    pub(crate) fn from_hosts(hosts: &[&str]) -> Arc<Self> {
        Arc::new(Self::new(Some(&hosts.join(",")), SystemNames::default))
    }

    /// May this host (already without port, lowercase) be in the `Host` header?
    fn allows(&self, host: &str) -> bool {
        ip_literal(host).is_some() || self.names_us(host)
    }

    fn names_us(&self, host: &str) -> bool {
        if self.fixed.contains(host) {
            return true;
        }
        let mut own = self.own.lock();
        if !own.1.contains(host) && own.0.elapsed() >= NAMES_EVERY {
            *own = (Instant::now(), (self.system)().hosts());
        }
        own.1.contains(host)
    }

    /// Does `host` (with or without port) really mean this device? Stricter than
    /// [`Self::allows`]: an IP address has to be one of its own.
    pub(crate) fn is_us(&self, host: &str) -> bool {
        let host = host_only(host);
        match ip_literal(&host) {
            Some(ip) => {
                self.fixed.contains(&host)
                    || ip.is_loopback()
                    || local_interface_ips().contains(&ip)
            }
            None => self.names_us(&host),
        }
    }
}

/// `10.0.0.5` or `[fd00::5]`.
fn ip_literal(host: &str) -> Option<IpAddr> {
    match host.strip_prefix('[') {
        Some(v6) => Some(IpAddr::V6(v6.strip_suffix(']')?.parse().ok()?)),
        None => Some(IpAddr::V4(host.parse().ok()?)),
    }
}

/// Own interface addresses (except link-local) from `/proc/net/fib_trie` (IPv4) and
/// `/proc/net/if_inet6` (IPv6). Needs neither libc nor a child process; missing files (not
/// Linux) yield an empty list.
fn local_interface_ips() -> Vec<IpAddr> {
    let mut ips: Vec<IpAddr> = Vec::new();
    if let Ok(t) = std::fs::read_to_string("/proc/net/fib_trie") {
        ips.extend(parse_fib_trie(&t).into_iter().map(IpAddr::V4));
    }
    if let Ok(t) = std::fs::read_to_string("/proc/net/if_inet6") {
        ips.extend(parse_if_inet6(&t).into_iter().map(IpAddr::V6));
    }
    ips
}

/// Local IPv4 addresses from `/proc/net/fib_trie`: an address line (`|-- a.b.c.d`) followed by
/// `/32 host LOCAL` is an address of this machine. Duplicates (tables "Main" and "Local") are
/// removed.
fn parse_fib_trie(text: &str) -> Vec<Ipv4Addr> {
    let mut out: Vec<Ipv4Addr> = Vec::new();
    let mut last: Option<Ipv4Addr> = None;
    for line in text.lines() {
        let t = line.trim();
        if let Some(addr) = t.strip_prefix("|--") {
            last = addr.trim().parse().ok();
        } else if t.starts_with("/32 host LOCAL") {
            if let Some(ip) = last.take() {
                if !out.contains(&ip) {
                    out.push(ip);
                }
            }
        }
    }
    out
}

/// Local IPv6 addresses from `/proc/net/if_inet6` (hex without colons in the first column).
/// Link-local (`fe80::/10`) is skipped: browsers write a zone (`%eth0`) into the host there,
/// which never matches.
fn parse_if_inet6(text: &str) -> Vec<Ipv6Addr> {
    text.lines()
        .filter_map(|l| l.split_whitespace().next())
        .filter(|h| h.len() == 32)
        .filter_map(|h| u128::from_str_radix(h, 16).ok())
        .map(Ipv6Addr::from)
        .filter(|ip| (ip.segments()[0] & 0xffc0) != 0xfe80)
        .collect()
}

/// Middleware: checks the `Host` header against the [`HostAllow`]. An unknown or missing host
/// yields a 421 and a log line with host and peer address.
pub async fn host_guard(
    State(allow): State<Arc<HostAllow>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    mut req: Request,
    next: Next,
) -> Response {
    let host = req
        .headers()
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .map(host_only);
    match host {
        Some(h) if allow.allows(&h) => {
            req.extensions_mut().insert(allow);
            next.run(req).await
        }
        Some(h) => {
            tracing::warn!(host = %h, %peer, "host allowlist: rejected");
            (StatusCode::MISDIRECTED_REQUEST, "unknown host").into_response()
        }
        None => {
            tracing::warn!(%peer, "host allowlist: rejected (no Host header)");
            (StatusCode::MISDIRECTED_REQUEST, "unknown host").into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actor_param_is_removed() {
        assert_eq!(strip_actor_param("actor=manual"), Some(String::new()));
        assert_eq!(
            strip_actor_param("a=1&actor=manual&b=2").as_deref(),
            Some("a=1&b=2")
        );
        assert_eq!(strip_actor_param("a=1&b=2"), None);
        // Parameters with similar names stay.
        assert_eq!(strip_actor_param("actors=x"), None);
    }

    #[test]
    fn uri_without_actor_keeps_path_and_rest() {
        let u: Uri = "/api/v1/volume?actor=manual".parse().unwrap();
        assert_eq!(uri_without_actor(&u).unwrap().to_string(), "/api/v1/volume");
        let u: Uri = "/api/v1/volume?x=1&actor=manual".parse().unwrap();
        assert_eq!(
            uri_without_actor(&u).unwrap().to_string(),
            "/api/v1/volume?x=1"
        );
        let u: Uri = "/api/v1/volume?x=1".parse().unwrap();
        assert!(uri_without_actor(&u).is_none());
        let u: Uri = "/api/v1/volume".parse().unwrap();
        assert!(uri_without_actor(&u).is_none());
    }

    #[test]
    fn internal_clients_are_detected() {
        let ip = |s: &str| Some(s.parse::<IpAddr>().unwrap());
        let none = HeaderMap::new();
        assert!(is_internal_client(ip("127.0.0.1"), &none));
        assert!(is_internal_client(ip("192.168.1.5"), &none));
        assert!(is_internal_client(ip("192.168.1.2"), &none));
        assert!(is_internal_client(ip("::1"), &none));
        assert!(is_internal_client(ip("fd00::1"), &none));
        assert!(is_internal_client(ip("::ffff:10.0.0.1"), &none));
        assert!(!is_internal_client(ip("8.8.8.8"), &none));
        assert!(!is_internal_client(ip("2001:db8::1"), &none));
        assert!(!is_internal_client(None, &none));
        // Tunnel: the peer is 127.0.0.1, but the client is external.
        for marker in [
            "cf-connecting-ip",
            "cf-ray",
            "cf-access-jwt-assertion",
            "cf-visitor",
        ] {
            let mut h = HeaderMap::new();
            h.insert(marker, HeaderValue::from_static("x"));
            assert!(!is_internal_client(ip("127.0.0.1"), &h), "{marker}");
        }
    }

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    /// What a device behind an ordinary router sees.
    fn fritzbox() -> SystemNames {
        SystemNames {
            hostname: "PiDash\n".into(),
            resolv: "# NetworkManager\nnameserver 10.0.0.1\nsearch fritz.box Example.ch.\n".into(),
        }
    }

    #[test]
    fn ip_addresses_and_own_name_are_allowed() {
        let a = HostAllow::new(Some(" Alias.lan , ,"), fritzbox);
        for h in [
            "localhost",
            "127.0.0.1",
            "192.168.1.20",
            "[::1]",
            "[fd00::5]",
            "pidash",
            "pidash.local",
            "pidash.fritz.box",
            "pidash.example.ch",
            "alias.lan",
        ] {
            assert!(a.allows(h), "{h}");
        }
        for h in [
            "",
            "evil.example",
            "pidash.evil.example",
            "pidash.lan",
            "fritz.box",
            "local",
            "10.0.0.1.evil.example",
            "010.0.0.1",
            "1.2.3",
            "[::1",
            "::1",
            "pidash.home.lan",
        ] {
            assert!(!a.allows(h), "{h}");
        }
        let full = || SystemNames {
            hostname: "Pi5.Home.Arpa".into(),
            resolv: String::new(),
        };
        let a = HostAllow::new(None, full);
        assert!(a.allows("pi5") && a.allows("pi5.home.arpa") && !a.allows("pidash"));
        assert!(!HostAllow::new(None, SystemNames::default).allows(".local"));
    }

    /// The router may answer only after PiDash has started.
    #[test]
    fn new_domain_from_the_router_counts_without_restart() {
        let mut a = HostAllow::new(None, SystemNames::default);
        a.system = fritzbox;
        assert!(!a.allows("pidash.fritz.box"), "look at most every 10 s");
        a.own.lock().0 = Instant::now().checked_sub(NAMES_EVERY).unwrap();
        assert!(a.allows("pidash.fritz.box"));
    }

    /// For the login, just any IP is not enough: it has to be this device.
    #[test]
    fn foreign_ip_is_not_this_device() {
        let a = HostAllow::new(None, fritzbox);
        for h in ["localhost:8080", "127.0.0.1", "[::1]:80", "pidash.local"] {
            assert!(a.is_us(h), "{h}");
        }
        assert!(a.allows("203.0.113.9") && !a.is_us("203.0.113.9"));
        assert!(!a.is_us("evil.example"));
    }

    #[test]
    fn fib_trie_yields_only_local_32s() {
        let t = "Main:\n  +-- 0.0.0.0/1 2 0 2\n     +-- 192.168.1.0/24 2 0 1\n        |-- 192.168.1.0\n           /24 link UNICAST\n        |-- 192.168.1.100\n           /32 host LOCAL\n        |-- 192.168.1.255\n           /32 link BROADCAST\n     +-- 127.0.0.0/8 2 0 2\n        |-- 127.0.0.0\n           /8 host LOCAL\n        |-- 127.0.0.1\n           /32 host LOCAL\nLocal:\n        |-- 192.168.1.100\n           /32 host LOCAL\n";
        assert_eq!(
            parse_fib_trie(t),
            vec![
                "192.168.1.100".parse::<Ipv4Addr>().unwrap(),
                "127.0.0.1".parse().unwrap()
            ]
        );
    }

    #[test]
    fn if_inet6_skips_link_local() {
        let t = "00000000000000000000000000000001 01 80 10 80       lo\nfe80000000000000000000fffe000001 02 40 20 80   eth0\nfd00000000000001000000fffe000001 02 40 00 00   eth0\n";
        let v = parse_if_inet6(t);
        assert_eq!(v.len(), 2);
        assert!(v.contains(&"::1".parse().unwrap()));
        assert!(v.contains(&"fd00:0:0:1:0:ff:fe00:1".parse().unwrap()));
    }

    #[test]
    fn real_interface_addresses_contain_loopback() {
        // Checks the parser against the real /proc of this machine (Linux).
        if std::path::Path::new("/proc/net/fib_trie").exists() {
            assert!(local_interface_ips().contains(&ip("127.0.0.1")));
        }
    }
}

/// Middleware behavior of [`actor_guard`].
#[cfg(test)]
mod actor_guard_tests {
    use super::actor_guard;
    use axum::{body::Body, extract::ConnectInfo, http::Request, routing::post, Router};
    use std::net::SocketAddr;
    use tower::ServiceExt;

    /// Returns the query string that the handler sees.
    fn probe() -> Router {
        Router::new()
            .route(
                "/x",
                post(|uri: axum::http::Uri| async move { uri.query().unwrap_or("").to_string() }),
            )
            .layer(axum::middleware::from_fn(actor_guard))
    }

    async fn seen_query(peer: &str, extra_header: Option<(&str, &str)>) -> String {
        let mut b = Request::builder().method("POST").uri("/x?actor=manual&k=1");
        if let Some((k, v)) = extra_header {
            b = b.header(k, v);
        }
        let mut req = b.body(Body::empty()).unwrap();
        let peer: SocketAddr = peer.parse().unwrap();
        req.extensions_mut().insert(ConnectInfo(peer));
        let resp = probe().oneshot(req).await.unwrap();
        let bytes = axum::body::to_bytes(resp.into_body(), 1024).await.unwrap();
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    /// GET keeps `actor` (read filter of the events query), even through the tunnel.
    #[tokio::test]
    async fn get_keeps_actor_as_filter_even_through_a_tunnel() {
        let app = Router::new()
            .route(
                "/x",
                axum::routing::get(|uri: axum::http::Uri| async move {
                    uri.query().unwrap_or("").to_string()
                }),
            )
            .layer(axum::middleware::from_fn(actor_guard));
        let mut req = Request::builder()
            .method("GET")
            .uri("/x?actor=routine")
            .header("cf-ray", "abc")
            .body(Body::empty())
            .unwrap();
        let peer: SocketAddr = "127.0.0.1:1".parse().unwrap();
        req.extensions_mut().insert(ConnectInfo(peer));
        let resp = app.oneshot(req).await.unwrap();
        let bytes = axum::body::to_bytes(resp.into_body(), 1024).await.unwrap();
        assert_eq!(&bytes[..], b"actor=routine");
    }

    #[tokio::test]
    async fn lan_client_keeps_actor() {
        assert_eq!(seen_query("192.168.1.5:1", None).await, "actor=manual&k=1");
    }

    #[tokio::test]
    async fn foreign_address_loses_actor() {
        assert_eq!(seen_query("203.0.113.9:1", None).await, "k=1");
    }

    #[tokio::test]
    async fn tunnel_request_loses_actor_despite_loopback_peer() {
        assert_eq!(
            seen_query("127.0.0.1:1", Some(("cf-ray", "abc"))).await,
            "k=1"
        );
    }
}

/// Middleware behavior of [`host_guard`] against a probe router, without a running server: the
/// peer is injected per request through `extensions.insert(ConnectInfo(..))`, just as
/// `into_make_service_with_connect_info` does in the real server.
#[cfg(test)]
mod host_guard_tests {
    use super::{host_guard, HostAllow};
    use axum::{
        body::Body,
        extract::ConnectInfo,
        http::{Request, StatusCode},
        routing::get,
        Router,
    };
    use std::net::SocketAddr;
    use std::sync::Arc;
    use tower::ServiceExt;

    /// Allowlist straight from test data (without the process environment, so that parallel
    /// tests are not disturbed).
    fn allow(hosts: &[&str]) -> Arc<HostAllow> {
        HostAllow::from_hosts(hosts)
    }

    fn probe(allow: Arc<HostAllow>) -> Router {
        Router::new()
            .route("/", get(|| async { "ok" }))
            .layer(axum::middleware::from_fn_with_state(allow, host_guard))
    }

    /// A request with an injected peer (as in the real server through ConnectInfo).
    fn req_with_peer(host: Option<&str>) -> Request<Body> {
        let mut b = Request::builder().uri("/");
        if let Some(h) = host {
            b = b.header("host", h);
        }
        let mut req = b.body(Body::empty()).unwrap();
        let peer: SocketAddr = "192.168.1.5:54321".parse().unwrap();
        req.extensions_mut().insert(ConnectInfo(peer));
        req
    }

    #[tokio::test]
    async fn known_host_gets_200() {
        let resp = probe(allow(&["pidash.home.lan"]))
            .oneshot(req_with_peer(Some("pidash.home.lan")))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn known_host_with_port_gets_200() {
        // The port is cut off (host_only), so the host matches.
        let resp = probe(allow(&["pidash.home.lan"]))
            .oneshot(req_with_peer(Some("pidash.home.lan:8080")))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn unknown_host_gets_421() {
        let resp = probe(allow(&["pidash.home.lan"]))
            .oneshot(req_with_peer(Some("evil.example")))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::MISDIRECTED_REQUEST);
    }

    #[tokio::test]
    async fn missing_host_header_gets_421() {
        // HTTP/1.1 requires Host; without it the request is not legitimate.
        let resp = probe(allow(&["pidash.home.lan"]))
            .oneshot(req_with_peer(None))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::MISDIRECTED_REQUEST);
    }

    #[tokio::test]
    async fn ipv6_loopback_is_allowed() {
        // `[::1]` contains `:` itself and must not be cut at the last one.
        let resp = probe(allow(&["[::1]"]))
            .oneshot(req_with_peer(Some("[::1]")))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }
}
