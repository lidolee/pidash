//! The cookies of the sign-in: their names and attributes, setting and reading them. What a value is
//! worth is decided in [`super::Gate`].

use axum::http::{header, HeaderMap, HeaderValue};
use axum::response::{IntoResponse, Response};

use super::clients::{COOKIE_DAYS, DAY};

pub(super) const COOKIE: &str = "pidash_device";
/// Secret of a browser that is waiting to be paired as a screen.
pub(super) const SCREEN_COOKIE: &str = "pidash_screen";

pub(crate) fn session_cookie(token: &str) -> Option<HeaderValue> {
    cookie(COOKIE, token, (COOKIE_DAYS * DAY) as u64, "Strict")
}

pub(crate) fn no_session() -> Option<HeaderValue> {
    cookie(COOKIE, "", 0, "Strict")
}

/// No `Secure` in the home network: PiDash has no certificate.
pub(super) fn cookie(name: &str, value: &str, age: u64, site: &str) -> Option<HeaderValue> {
    let text = format!("{name}={value}; Path=/; Max-Age={age}; HttpOnly; SameSite={site}");
    let mut v = HeaderValue::from_str(&text).ok()?;
    v.set_sensitive(true);
    Some(v)
}

/// Response with cookies; none of this belongs in a cache.
pub(crate) fn with_cookies(
    r: impl IntoResponse,
    cookies: impl IntoIterator<Item = HeaderValue>,
) -> Response {
    let mut r = r.into_response();
    let h = r.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    for c in cookies {
        h.append(header::SET_COOKIE, c);
    }
    r
}

/// All values of the cookie `name` (it can occur more than once).
pub(super) fn cookies<'h>(headers: &'h HeaderMap, name: &'h str) -> impl Iterator<Item = &'h str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(move |p| p.trim().strip_prefix(name)?.strip_prefix('='))
}

/// Whether this browser shows the wall display or is waiting to be paired. Only for sending it to
/// the right page: whether the cookie is valid is checked by [`super::Gate`].
pub(crate) fn has_screen_cookie(headers: &HeaderMap) -> bool {
    cookies(headers, SCREEN_COOKIE).next().is_some()
}
