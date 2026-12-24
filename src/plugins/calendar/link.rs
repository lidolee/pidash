//! Calendars behind an iCal link. The link is usually secret: it exists only in the file and in
//! the configuration curl receives on stdin.
//!
//! Links from the web UI must not use the device as a stepping stone into the home network
//! ([`PUBLIC`]): https only, the name is resolved here, curl connects to exactly the checked
//! address, and every redirect goes through the same checks.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

use axum::http::StatusCode;
use url::{Host, Url};

use crate::error::AppError;

use super::fetch::{self, Error};

const MAX_BYTES: usize = 5 << 20;
const MAX_REDIRECTS: usize = 3;
/// For everything together: the server answers every request within 20 s at most.
const DEADLINE: Duration = Duration::from_secs(15);

/// What a link may do.
#[derive(Clone, Copy)]
pub(super) struct Guard {
    /// Allowed targets; `None` = anything, but without redirects.
    reach: Option<fn(IpAddr) -> bool>,
    scheme: &'static str,
}

/// `calendars.txt`: written only by whoever administers the device, so a calendar in the home
/// network is allowed as well.
pub(super) const TRUSTED: Guard = Guard {
    reach: None,
    scheme: "",
};
/// From the web UI.
pub(super) const PUBLIC: Guard = Guard {
    reach: Some(public),
    scheme: "https",
};

/// Checks the input and turns it into an address.
pub(super) fn address(text: &str) -> Result<Url, AppError> {
    let bad = |code, message| AppError::coded(StatusCode::BAD_REQUEST, code, message);
    let form = || {
        let message = "Paste a link that starts with https:// or webcal://.";
        bad("calendar_link_form", message)
    };
    let text = text.trim();
    let web = match text.get(..9) {
        Some(p) if p.eq_ignore_ascii_case("webcal://") => format!("https://{}", &text[9..]),
        _ => text.to_string(),
    };
    let url = Url::parse(&web).map_err(|_| form())?;
    if !allowed(&url, "https") || web.len() > 2048 {
        return Err(form());
    }
    if url.host_str() == Some("calendar.google.com") && !url.path().starts_with("/calendar/ical/") {
        return Err(bad("calendar_google_page", "This is the address of a Google Calendar page. Copy the “Secret address in iCal format” instead."));
    }
    Ok(url)
}

/// Passwords in the address are not supported.
fn allowed(url: &Url, scheme: &str) -> bool {
    url.scheme() == scheme
        && url.host().is_some()
        && url.username().is_empty()
        && url.password().is_none()
}

/// Loads the calendar as text.
pub(super) async fn load(url: &str, guard: Guard) -> Result<String, Error> {
    let Some(reach) = guard.reach else {
        return calendar(fetch::request(url, &[], 20, MAX_BYTES).await?);
    };
    let go = async {
        let mut url = Url::parse(url).map_err(|_| Error::Gone)?;
        for _ in 0..=MAX_REDIRECTS {
            if !allowed(&url, guard.scheme) {
                return Err(Error::NoCalendar);
            }
            let pin = pin(&url, reach).await?;
            // A proxy would resolve the name itself and bypass the check.
            let options = [("resolve", pin.as_str()), ("noproxy", "*")];
            let r = fetch::request(url.as_str(), &options, DEADLINE.as_secs(), MAX_BYTES).await?;
            match r.location {
                Some(l) => url = Url::parse(&l).map_err(|_| Error::NoCalendar)?,
                None => return calendar(r),
            }
        }
        Err(Error::NoCalendar)
    };
    let late = tokio::time::timeout(DEADLINE, go).await;
    late.unwrap_or(Err(Error::Offline))
}

fn calendar(r: fetch::Reply) -> Result<String, Error> {
    match r.status {
        0 | 200 => {}
        429 | 500..=599 => return Err(Error::Busy(r.retry_after)),
        _ => return Err(Error::Gone),
    }
    // A login or error page with status 200 is not an empty calendar.
    let text = String::from_utf8(r.body).map_err(|_| Error::NoCalendar)?;
    let ok = text.contains("BEGIN:VCALENDAR");
    ok.then_some(text).ok_or(Error::NoCalendar)
}

/// Resolves the name and pins curl to the allowed addresses: otherwise the second lookup (in
/// curl) could point into the home network.
async fn pin(url: &Url, reach: fn(IpAddr) -> bool) -> Result<String, Error> {
    let port = url.port_or_known_default().ok_or(Error::NoCalendar)?;
    let ips: Vec<IpAddr> = match url.host().ok_or(Error::NoCalendar)? {
        Host::Ipv4(ip) => vec![ip.into()],
        Host::Ipv6(ip) => vec![ip.into()],
        Host::Domain(name) => {
            let found = tokio::net::lookup_host((name, port)).await;
            let found = found.map_err(|_| Error::Offline)?;
            found.map(|a: SocketAddr| a.ip()).collect()
        }
    };
    let ok = ips.iter().filter(|ip| reach(**ip));
    let ok: Vec<String> = ok
        .map(|ip| match ip {
            IpAddr::V4(ip) => ip.to_string(),
            IpAddr::V6(ip) => format!("[{ip}]"),
        })
        .collect();
    if ok.is_empty() {
        return Err(Error::Private);
    }
    let host = url.host_str().unwrap_or_default();
    Ok(format!("{host}:{port}:{}", ok.join(",")))
}

/// Is the address on the public internet and not in the user's own home?
fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => public_v4(ip),
        IpAddr::V6(ip) => public_v6(ip) && !own_network(ip, &own_addresses()),
    }
}

fn public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    let special = ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_documentation()
        || a == 0
        || a >= 224 // multicast, reserved, broadcast
        || (a == 100 && (64..128).contains(&b)) // provider network (CGNAT)
        || (a == 192 && b == 0 && c == 0)
        || (a == 198 && (b == 18 || b == 19));
    !special
}

fn public_v6(ip: Ipv6Addr) -> bool {
    let s = ip.segments();
    let v4 = |hi: u16, lo: u16| public_v4(Ipv4Addr::from((u32::from(hi) << 16) | u32::from(lo)));
    match s {
        // NAT64 and 6to4 embed an IPv4 address.
        [0x64, 0xff9b, 0, 0, 0, 0, hi, lo] => v4(hi, lo),
        [0x2002, hi, lo, ..] => v4(hi, lo),
        // Teredo and other special ranges, documentation addresses
        [0x2001, b, ..] if b < 0x200 || b == 0xdb8 => false,
        [0x3fff, b, ..] if b < 0x1000 => false,
        _ => s[0] & 0xe000 == 0x2000,
    }
}

/// With IPv6, devices at home have public addresses, too: providers usually assign a line a /56
/// or a smaller network.
fn own_network(ip: Ipv6Addr, own: &[Ipv6Addr]) -> bool {
    let net = |ip: &Ipv6Addr| ip.to_bits() >> 72;
    own.iter().any(|o| net(o) == net(&ip))
}

fn own_addresses() -> Vec<Ipv6Addr> {
    let list = std::fs::read_to_string("/proc/net/if_inet6").unwrap_or_default();
    let parse = |l: &str| u128::from_str_radix(l.split(' ').next()?, 16).ok();
    list.lines().filter_map(parse).map(Ipv6Addr::from).collect()
}

#[cfg(test)]
pub(super) mod tests;
