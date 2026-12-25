//! The middleware around all routes that has to do with security and caching. The assets themselves are
//! served by [`crate::assets`].
//!
//! - [`host_guard`] only answers to the names of this device ([`hosts`]).
//! - [`csrf_guard`] only lets through whom the login knows ([`crate::login`]), and nothing that
//!   a foreign site triggered ([`crate::request::cross_origin`]).
//! - [`actor_guard`] removes `?actor=` from requests that do not come from the LAN.
//! - [`security_headers`] sets conservative headers that break nothing. There is deliberately no
//!   full `Content-Security-Policy` yet: the pages use inline scripts, which would need nonces.

mod hosts;

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use axum::{
    extract::{ConnectInfo, Request, State},
    http::{header, HeaderMap, HeaderValue, StatusCode, Uri},
    middleware::Next,
    response::Response,
};

use crate::login::{is_open, no_remote_access, Caller, Gate, Pass, Visitor};
use crate::request::via_tunnel;
pub use hosts::{host_guard, HostAllow};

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
    // The files of the login page are the same for everyone, unless a renewed cookie comes along.
    let private = api || pass.renew.is_some() || !is_open(req.method(), path);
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
