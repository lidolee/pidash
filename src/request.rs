//! What a request reveals about its sender: address, key, originating page. Read-only; the
//! decisions are made by [`crate::login`] and [`crate::web`].

use std::collections::HashSet;
use std::net::{IpAddr, Ipv6Addr};

use axum::http::{header, HeaderMap};

/// Host part (without port, lowercase) of a `Host` header value.
///
/// IPv6 literals in brackets contain `:` themselves, so they must not be cut at the last `:`.
/// Their host is everything up to and including `]`; a following `:port` is dropped (`[::1]`
/// and `[::1]:80` both yield `[::1]`).
pub(crate) fn host_only(v: &str) -> String {
    let v = v.trim();
    let no_port = if v.starts_with('[') {
        match v.find(']') {
            Some(i) => &v[..=i],
            None => v,
        }
    } else {
        v.rsplit_once(':').map(|(h, _)| h).unwrap_or(v)
    };
    no_port.trim().to_ascii_lowercase()
}

// ---------- Request policy ----------

/// Characters of a `PIDASH_API_TOKEN` that nobody can guess.
const SAFE_TOKEN: usize = 32;

/// Access rules from the environment (like [`crate::web::HostAllow`]): the settings page must
/// not be able to move this security boundary.
///
/// - `PIDASH_API_TOKEN` works like an API key.
/// - `PIDASH_EXTENSION_IDS` (comma-separated): only these browser extensions get through, and
///   they need a key as well. Without the variable, any extension counts.
#[derive(Default)]
pub struct RequestPolicy {
    api_token: Option<String>,
    extension_ids: Option<HashSet<String>>,
}

impl RequestPolicy {
    /// Reads the environment (`PIDASH_API_TOKEN`, `PIDASH_EXTENSION_IDS`).
    pub fn from_env() -> Self {
        let env = crate::env_config::global();
        let p = Self::from_values(env.api_token(), env.extension_ids());
        if p.api_token.is_some() {
            tracing::info!("PIDASH_API_TOKEN is accepted as an API key");
        }
        if p.token_is_short() {
            tracing::warn!(
                "PIDASH_API_TOKEN is shorter than {SAFE_TOKEN} characters and could be guessed. \
                 Make a new one with `openssl rand -hex 32`, or use `pidash key add`"
            );
        }
        match &p.extension_ids {
            None => tracing::warn!(
                "PIDASH_EXTENSION_IDS not set: any browser extension with an API key may control PiDash"
            ),
            Some(ids) if ids.is_empty() => tracing::warn!(
                "PIDASH_EXTENSION_IDS is set but empty: no browser extension may control PiDash"
            ),
            Some(_) => {}
        }
        let odd = p.unusable_ids();
        if !odd.is_empty() {
            tracing::warn!(
                entries = ?odd,
                "PIDASH_EXTENSION_IDS: not an extension ID, ignored. Separate the IDs with commas"
            );
        }
        p
    }

    /// Pure construction from the raw values (testable without changing the environment). An empty
    /// or blank token counts as "not set". A list that is set always limits: empty, blank or
    /// unreadable, it lets no extension through instead of all of them.
    pub fn from_values(token: Option<&str>, ext_ids: Option<&str>) -> Self {
        let api_token = token
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_string);
        let extension_ids = ext_ids.map(|v| {
            v.split(',')
                .map(|i| i.trim().to_ascii_lowercase())
                .filter(|i| !i.is_empty())
                .collect::<HashSet<_>>()
        });
        Self {
            api_token,
            extension_ids,
        }
    }

    /// Attempts at a key are not limited, which is safe only for one that nobody can guess. A short
    /// one still works: refusing it would lock out existing devices at an update.
    fn token_is_short(&self) -> bool {
        let token = self.api_token.as_deref();
        token.is_some_and(|t| t.chars().count() < SAFE_TOKEN)
    }

    /// Entries of the allowlist that no browser sends as an extension ID, sorted. They stay in the
    /// list, where they match nothing.
    fn unusable_ids(&self) -> Vec<String> {
        let mut odd: Vec<_> = self.extension_ids.iter().flatten().cloned().collect();
        odd.retain(|id| !is_extension_id(id));
        odd.sort();
        odd
    }

    /// Does the request carry a valid `Authorization: Bearer <token>`? Compared in constant
    /// time so that the response time does not reveal the token.
    pub(crate) fn bearer_ok(&self, headers: &HeaderMap) -> bool {
        let Some(expected) = self.api_token.as_deref() else {
            return false;
        };
        bearer(headers).is_some_and(|g| ct_eq(g.as_bytes(), expected.as_bytes()))
    }

    /// Does the request come from a browser extension (`None` = no), and is it in the allowlist?
    /// `Some(None)` = no allowlist is set.
    pub(crate) fn extension_listed(&self, headers: &HeaderMap) -> Option<Option<bool>> {
        let allowed = self.extension_origin_allowed(origin(headers)?)?;
        Some(self.extension_ids.is_some().then_some(allowed))
    }

    /// May this extension origin pass? `origin` is the full value
    /// (`chrome-extension://<id>`); `None` if it is not an extension.
    fn extension_origin_allowed(&self, origin: &str) -> Option<bool> {
        // chrome-, moz-, safari-web-extension: every browser has a scheme of its own.
        let (scheme, id) = origin.split_once("://")?;
        if !scheme.to_ascii_lowercase().ends_with("-extension") {
            return None;
        }
        let id = id.trim_end_matches('/').to_ascii_lowercase();
        Some(match &self.extension_ids {
            None => true,
            Some(list) => list.contains(&id),
        })
    }
}

/// The host of an extension origin: 32 letters from a to p in Chrome, a UUID in Firefox and Safari.
fn is_extension_id(id: &str) -> bool {
    let chrome = id.len() == 32 && id.bytes().all(|b| (b'a'..=b'p').contains(&b));
    let uuid = id.len() == 36
        && id.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        });
    chrome || uuid
}

fn origin(headers: &HeaderMap) -> Option<&str> {
    headers.get(header::ORIGIN).and_then(|h| h.to_str().ok())
}

/// Key from `Authorization: Bearer <key>` or from the password of `Basic` (Stream Deck: there
/// it is stored once for all buttons, in protected storage). The user name does not matter.
pub(crate) fn bearer(headers: &HeaderMap) -> Option<String> {
    let v = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, rest) = v.split_once(' ')?;
    let rest = rest.trim();
    if scheme.eq_ignore_ascii_case("bearer") {
        return Some(rest.into());
    }
    if !scheme.eq_ignore_ascii_case("basic") {
        return None;
    }
    let plain = String::from_utf8(base64(rest)?).ok()?;
    Some(plain.split_once(':')?.1.into())
}

/// Decodes RFC 4648; `None` on foreign characters.
fn base64(text: &str) -> Option<Vec<u8>> {
    let (mut out, mut acc, mut bits) = (Vec::new(), 0u32, 0);
    for b in text.trim_end_matches('=').bytes() {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        acc = (acc << 6 | u32::from(v)) & 0xfff;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

/// Triggered by another site? The port counts too (cookies and SameSite do not distinguish
/// ports, and the Pi also runs e.g. Snapweb); for GETs without `Origin`, `Sec-Fetch-Site`
/// decides.
pub(crate) fn cross_origin(headers: &HeaderMap) -> bool {
    let get = |name: header::HeaderName| headers.get(name).map(|v| v.to_str().unwrap_or(""));
    if let Some(origin) = get(header::ORIGIN) {
        let from = url::Url::parse(origin).ok().and_then(|u| {
            let host = u.host_str()?.to_ascii_lowercase();
            Some((host, u.port_or_known_default()?, u.scheme() == "https"))
        });
        let Some((host, port, https)) = from else {
            return true;
        };
        let to = get(header::HOST).unwrap_or("").trim();
        let to_host = host_only(to);
        // Without a port in the Host header, the default port of the scheme applies.
        let to_port = to
            .get(to_host.len()..)
            .and_then(|p| p.strip_prefix(':'))
            .map_or(Some(if https { 443 } else { 80 }), |p| p.parse().ok());
        return host != to_host || Some(port) != to_port;
    }
    matches!(
        get(header::HeaderName::from_static("sec-fetch-site")),
        Some("cross-site" | "same-site")
    )
}

/// Compares two byte sequences in constant time (for equal lengths). The length itself may
/// leak; the token is fixed anyway.
pub(crate) fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Did it come in through Cloudflare? Cloudflare always sets `cf-…` headers, even with a
/// rewritten `Host`; the peer is `127.0.0.1` there and tells nothing.
pub(crate) fn via_tunnel(headers: &HeaderMap) -> bool {
    headers.keys().any(|h| h.as_str().starts_with("cf-"))
}

/// A program on the device itself: loopback, and not through a proxy.
pub(crate) fn from_this_device(peer: IpAddr, headers: &HeaderMap) -> bool {
    let forwarded = |h: &header::HeaderName| h.as_str().contains("forwarded");
    peer.to_canonical().is_loopback() && !via_tunnel(headers) && !headers.keys().any(forwarded)
}

/// Is the display on the device or a command there asking? Stricter than [`from_this_device`],
/// because the code for the first account is at stake. A proxy on the device would also come
/// from loopback, so nothing may hint at one, and the browser must have opened `localhost`.
pub(crate) fn shown_on_this_device(peer: IpAddr, headers: &HeaderMap) -> bool {
    let host = headers.get(header::HOST).and_then(|h| h.to_str().ok());
    let here = ["localhost", "127.0.0.1", "[::1]"].contains(&&*host_only(host.unwrap_or("")));
    let proxy = ["via", "x-real-ip"]
        .iter()
        .any(|h| headers.contains_key(*h));
    here && !proxy && !cross_origin(headers) && from_this_device(peer, headers)
}

/// Is it a page of PiDash in the browser on the device's own screen? A browser says where a request
/// comes from only on `localhost` or over https, and no page can forge it. So this leaves out other
/// pages and the programs on the device that fetch an address someone gave them. It does not stop a
/// client that writes its own headers: behind a proxy on the device that sends none of those
/// [`shown_on_this_device`] looks for, anyone in the network passes (SECURITY.md).
pub(crate) fn own_screen(peer: IpAddr, headers: &HeaderMap) -> bool {
    let site = headers.get("sec-fetch-site");
    site.is_some_and(|v| v == "same-origin") && shown_on_this_device(peer, headers)
}

/// Address of a client as one device: IPv6 as a /64, because a single connection owns that
/// much and browsers change their address within it.
pub(crate) fn client_ip(peer: IpAddr) -> IpAddr {
    match peer.to_canonical() {
        IpAddr::V6(v6) => Ipv6Addr::from(u128::from(v6) & (!0 << 64)).into(),
        v4 => v4,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    #[test]
    fn host_only_strips_port() {
        assert_eq!(host_only("192.168.1.20"), "192.168.1.20");
        assert_eq!(host_only("192.168.1.20:8080"), "192.168.1.20");
        assert_eq!(host_only("Pidash.Example.ORG"), "pidash.example.org");
        // An IPv6 literal contains `:` itself and must not be split at the last one.
        assert_eq!(host_only("[::1]"), "[::1]");
        assert_eq!(host_only("[::1]:80"), "[::1]");
        assert_eq!(host_only("[2001:DB8::1]:443"), "[2001:db8::1]");
    }

    #[test]
    fn host_only_dns_form() {
        // Plain DNS host with port: port removed, lowercase.
        assert_eq!(host_only("Pidash.Example.ORG:443"), "pidash.example.org");
        // Trailing dot (FQDN root): deliberately kept, so it only matches hosts written the
        // same way.
        assert_eq!(host_only("pidash.example.org."), "pidash.example.org.");
    }

    #[test]
    fn cross_origin_detects_foreign_sites() {
        let cross = |headers: &[(&'static str, &str)]| {
            let pairs = headers.iter().map(|(k, v)| {
                let k = header::HeaderName::from_static(k);
                (k, HeaderValue::from_str(v).unwrap())
            });
            cross_origin(&pairs.collect())
        };
        let from = |host, origin| cross(&[("host", host), ("origin", origin)]);
        assert!(!from("pidash.lan", "http://pidash.lan"));
        assert!(!from("192.0.2.1:8080", "http://192.0.2.1:8080"));
        assert!(!from("[::1]", "http://[::1]"));
        assert!(from("pidash.lan", "http://evil.example"));
        // The device runs other services as well, e.g. Snapweb.
        assert!(from("pidash.lan", "http://pidash.lan:1780"));
        // Embedded frames without an origin, extensions.
        assert!(from("pidash.lan", "null"));
        assert!(from("pidash.lan", "chrome-extension://pidash.lan"));
        let site = |v| cross(&[("host", "pidash.lan"), ("sec-fetch-site", v)]);
        assert!(site("cross-site") && site("same-site"));
        assert!(!site("same-origin") && !site("none") && !cross(&[]));
    }

    #[test]
    fn ct_eq_compares_content_and_length() {
        assert!(ct_eq(b"secret", b"secret"));
        assert!(!ct_eq(b"secret", b"secreT"));
        assert!(!ct_eq(b"secret", b"secret2"));
        assert!(ct_eq(b"", b""));
    }

    const CHROME_ORIGIN: &str = "chrome-extension://abcdefghijklmnopabcdefghijklmnop";

    #[test]
    fn policy_from_values_normalizes() {
        let p = RequestPolicy::from_values(Some("  tok  "), Some(" ABC , def ,, "));
        assert_eq!(p.api_token.as_deref(), Some("tok"));
        let ids = p.extension_ids.expect("list");
        assert!(ids.contains("abc") && ids.contains("def") && ids.len() == 2);
        // An empty or blank token is not set.
        let p = RequestPolicy::from_values(Some("   "), None);
        assert!(p.api_token.is_none() && p.extension_ids.is_none());
    }

    #[test]
    fn a_token_that_could_be_guessed_is_noticed_but_works() {
        let policy = |token: &str| RequestPolicy::from_values(Some(token), None);
        assert!(policy("livingroom").token_is_short());
        assert!(policy("livingroom").api_token.is_some());
        assert!(!policy(&"a1".repeat(16)).token_is_short());
        assert!(!RequestPolicy::default().token_is_short());
    }

    #[test]
    fn a_list_without_a_usable_entry_allows_no_extension() {
        for value in ["", "   ", ",", " , ,, "] {
            let p = RequestPolicy::from_values(None, Some(value));
            let mut h = HeaderMap::new();
            h.insert(header::ORIGIN, HeaderValue::from_static(CHROME_ORIGIN));
            assert_eq!(p.extension_listed(&h), Some(Some(false)), "{value:?}");
            for origin in ["moz-extension://abc", "safari-web-extension://abc"] {
                let allowed = p.extension_origin_allowed(origin);
                assert_eq!(allowed, Some(false), "{value:?} {origin}");
            }
            assert_eq!(p.unusable_ids(), Vec::<String>::new(), "{value:?}");
        }
    }

    #[test]
    fn a_malformed_list_allows_only_what_it_names() {
        // Spaces or semicolons instead of commas, a pasted origin, a wildcard: none of them opens the
        // door for an extension that is not named.
        for value in [
            "abcdefghijklmnopabcdefghijklmnop abcdefghijklmnopabcdefghijklmnoa",
            "abcdefghijklmnopabcdefghijklmnop;abcdefghijklmnopabcdefghijklmnoa",
            "chrome-extension://abcdefghijklmnopabcdefghijklmnop",
            "*",
            "true",
        ] {
            let p = RequestPolicy::from_values(None, Some(value));
            for origin in [
                CHROME_ORIGIN,
                "chrome-extension://other",
                "moz-extension://abc",
            ] {
                assert_eq!(
                    p.extension_origin_allowed(origin),
                    Some(false),
                    "{value:?} {origin}"
                );
            }
            assert_eq!(p.unusable_ids().len(), 1, "{value:?}");
        }
    }

    #[test]
    fn the_valid_part_of_a_list_still_counts() {
        let firefox = "0f6e9c1a-3b2d-4c5e-8f70-123456789abc";
        let value = format!(
            "ABCDEFGHIJKLMNOPabcdefghijklmnop, !!!, {firefox}, abcdefghijklmnopqrstuvwxyzabcdef"
        );
        let p = RequestPolicy::from_values(None, Some(&value));
        assert_eq!(p.extension_origin_allowed(CHROME_ORIGIN), Some(true));
        assert_eq!(
            p.extension_origin_allowed(&format!("moz-extension://{firefox}")),
            Some(true)
        );
        assert_eq!(
            p.extension_origin_allowed("chrome-extension://other"),
            Some(false)
        );
        assert_eq!(
            p.unusable_ids(),
            ["!!!", "abcdefghijklmnopqrstuvwxyzabcdef"]
        );
    }

    #[test]
    fn bearer_parser_accepts_only_the_right_token() {
        let p = RequestPolicy::from_values(Some("tok"), None);
        let mk = |v: &str| {
            let mut h = HeaderMap::new();
            h.insert(header::AUTHORIZATION, HeaderValue::from_str(v).unwrap());
            h
        };
        assert!(p.bearer_ok(&mk("Bearer tok")));
        assert!(p.bearer_ok(&mk("bearer tok")));
        assert!(!p.bearer_ok(&mk("Bearer wrong")));
        assert!(!p.bearer_ok(&mk("Basic tok")));
        assert!(!p.bearer_ok(&mk("tok")));
        assert!(!p.bearer_ok(&HeaderMap::new()));
        // Without a configured token nothing is ever accepted.
        assert!(!RequestPolicy::default().bearer_ok(&mk("Bearer tok")));
    }

    #[test]
    fn extension_origin_rules() {
        let open = RequestPolicy::default();
        assert_eq!(
            open.extension_origin_allowed("chrome-extension://abc"),
            Some(true)
        );
        assert_eq!(open.extension_origin_allowed("https://x.example"), None);
        let strict = RequestPolicy::from_values(None, Some("abc"));
        assert_eq!(
            strict.extension_origin_allowed("chrome-extension://ABC"),
            Some(true)
        );
        assert_eq!(
            strict.extension_origin_allowed("chrome-extension://other"),
            Some(false)
        );
        assert_eq!(
            strict.extension_origin_allowed("moz-extension://abc"),
            Some(true)
        );
        for (origin, allowed) in [("abc", true), ("other", false)] {
            let origin = format!("safari-web-extension://{origin}");
            assert_eq!(strict.extension_origin_allowed(&origin), Some(allowed));
        }
    }

    #[test]
    fn forwarding_headers_do_not_count() {
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        assert_eq!(client_ip(ip("2001:db8:1:2:3::4")), ip("2001:db8:1:2::"));
        assert_eq!(client_ip(ip("::ffff:10.0.0.7")), ip("10.0.0.7"));
        let (lo, none) = (ip("127.0.0.1"), HeaderMap::new());
        assert!(from_this_device(lo, &none) && !from_this_device(ip("192.168.1.5"), &none));
        let mut h = HeaderMap::new();
        h.insert("x-forwarded-for", HeaderValue::from_static("10.0.0.7"));
        assert!(!from_this_device(lo, &h));
    }

    #[test]
    fn cross_origin_considers_the_port() {
        let foreign =
            |host: &'static str, origin: Option<&'static str>, site: Option<&'static str>| {
                let mut h = HeaderMap::new();
                h.insert(header::HOST, HeaderValue::from_static(host));
                if let Some(o) = origin {
                    h.insert(header::ORIGIN, HeaderValue::from_static(o));
                }
                if let Some(s) = site {
                    h.insert("sec-fetch-site", HeaderValue::from_static(s));
                }
                cross_origin(&h)
            };
        for (host, origin) in [
            ("pidash", "http://pidash"),
            ("Pidash:80", "http://pidash"),
            ("pidash:8080", "http://pidash:8080"),
            // Behind a tunnel: HTTPS outside, host without port.
            ("pidash.example", "https://pidash.example"),
            ("[::1]:8080", "http://[::1]:8080"),
        ] {
            assert!(!foreign(host, Some(origin), None), "{host} {origin}");
        }
        for (host, origin) in [
            ("pidash", "http://evil.example"),
            // Snapweb on the same Pi.
            ("pidash", "http://pidash:1780"),
            ("pidash:8080", "http://pidash"),
            ("pidash", "null"),
            ("pidash", "chrome-extension://abc"),
        ] {
            assert!(foreign(host, Some(origin), None), "{host} {origin}");
        }
        assert!(!foreign("pidash", None, None));
        assert!(!foreign("pidash", None, Some("same-origin")));
        assert!(!foreign("pidash", None, Some("none")));
        assert!(foreign("pidash", None, Some("cross-site")));
        assert!(foreign("pidash", None, Some("same-site")));
    }
}
