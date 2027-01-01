//! The one reviewed table of who may call what, by method and path. An address that is not named here
//! is for the owner and for API keys. [`super::Gate::check`] applies the table; who is asking and
//! whether that is still valid is not decided here.

use axum::http::Method;

use crate::google::CALLBACK;

/// API paths a paired screen may read: what the wall display shows.
pub(super) const SCREEN_READS: &[&str] = &[
    "/api/appointments",
    "/api/audio",
    "/api/time",
    "/api/today",
    "/api/v1/audio/events",
    "/api/v1/audio/nowplaying",
    "/api/v1/displays/alerts",
    "/api/v1/playlists",
    "/api/v1/problems",
    "/api/v1/radio",
    "/api/v1/sunrise",
    "/api/v1/volume",
    "/api/v1/youtube/watch",
    "/api/weather",
];

/// What the browser extension (extensions/sunrise-tv) reports on the wall displays: state of the picture,
/// channel list, window closed, its version. And what a wall display says about a video from YouTube.
pub(super) const SCREEN_WRITES: &[&str] = &[
    "/api/v1/sunrise/channels",
    "/api/v1/sunrise/close",
    "/api/v1/sunrise/extension",
    "/api/v1/sunrise/failed",
    "/api/v1/sunrise/state",
    "/api/v1/youtube/watch/report",
    FRAME,
];

pub(super) const LOGIN: &str = "/api/v1/login";
pub(super) const SCREEN: &str = "/api/v1/login/screen";
/// A single browser, screen or key.
const CLIENT: &str = "/api/v1/login/clients/";
/// Token for the frame around Sunrise TV.
pub(super) const FRAME: &str = "/api/v1/login/screen/frame";
/// Creates the first account.
pub(super) const SETUP: &str = "/api/v1/login/setup";
/// The code for it, only for the device itself.
pub(super) const SETUP_CODE: &str = "/api/v1/login/setup-code";
/// Pairs a screen with its code.
pub(super) const SCREENS: &str = "/api/v1/login/screens";
/// Asks for the code for a new password; the device's own screen reads it here.
pub(super) const FORGOT: &str = "/api/v1/login/forgot";
/// Sets a new password with that code.
pub(super) const RESET: &str = "/api/v1/login/reset";
/// Asked by pidash-update.sh on the device without a key: is a prayer near?
pub(super) const UPDATE: &str = "/api/v1/update";
pub(super) const CONNECTIONS: &str = "/api/v1/profile/connections";
const OUTLOOK: &str = "/api/v1/profile/outlook";
pub(super) const CONNECT_CALENDAR: &str = "/login/google/calendar";

/// Only for the signed-in owner. A stolen key must not issue new keys, pair or remove devices, or
/// get at the backup or the calendar.
const PEOPLE_ONLY: &[&str] = &[
    LOGIN,
    CONNECT_CALENDAR,
    "/api/v1/backup",
    "/api/v1/bluetooth",
    "/api/v1/devices",
    "/api/v1/plugins",
    "/api/v1/profile",
];

pub(super) fn people_only(m: &Method, path: &str) -> bool {
    let under = |base: &&str| {
        let rest = path.strip_prefix(*base);
        rest.is_some_and(|p| p.is_empty() || p.starts_with('/'))
    };
    // A key may ask whether there is an update, but not install it.
    PEOPLE_ONLY.iter().any(under) || !is_read(m) && path.starts_with("/api/v1/update/")
}

pub(super) fn is_read(m: &Method) -> bool {
    [Method::GET, Method::HEAD, Method::OPTIONS].contains(m)
}

/// Pages for controlling PiDash: without a sign-in they lead to the sign-in page.
pub(crate) fn is_control_page(path: &str) -> bool {
    matches!(
        path,
        "/home"
            | "/listen"
            | "/devices"
            | "/settings"
            // Former addresses, they redirect.
            | "/profile"
            | "/listen/music"
            | "/listen/tv"
            | "/house/lights"
            | "/house/desk"
            | "/house/displays"
            | "/start"
    ) || settings_page(path)
}

/// Every page of the settings, also a former one and one of a feature that is switched off: they
/// redirect. Not the files next to them.
fn settings_page(path: &str) -> bool {
    let page = path.strip_prefix("/settings/");
    page.is_some_and(|p| !p.is_empty() && !p.contains(['/', '.']))
}

/// Everything a person opens as an address: a redirect helps more than a 401 here.
pub(super) fn is_page(path: &str) -> bool {
    is_control_page(path)
        || matches!(
            path,
            "/" | "/login"
                | CONNECT_CALENDAR
                | "/cockpit"
                | "/automations"
                | "/house"
                | "/settings/audio"
                | "/settings/catalogue"
                | "/settings/automations"
        )
}

/// Without any credentials: the sign-in page with its files, sign-in and setup, a new password with the
/// code from the device's own screen, the return from Google
/// (there the flow that was begun counts, [`super::flow`]), the pairing of a screen, the signed browser
/// extension (Chrome fetches it without a cookie; it contains nothing secret) and `/healthz` (then
/// only "ok").
pub(crate) fn is_open(m: &Method, path: &str) -> bool {
    if path == SCREEN {
        return is_read(m) || m == Method::POST;
    }
    if m == Method::POST {
        return [LOGIN, SETUP, FORGOT, RESET].contains(&path);
    }
    // `/r/{rev}/…`: the same file with its revision in the address.
    let file = path
        .strip_prefix("/r/")
        .and_then(|p| p.find('/').map(|i| &p[i..]))
        .unwrap_or(path);
    let dirs = [
        "/fonts/",
        "/icons/",
        "/pages/login/",
        "/settings/js/",
        "/ext/pidash-tv/",
    ];
    is_read(m)
        && (matches!(path, LOGIN | "/login" | CALLBACK | "/healthz")
            || file == "/settings/settings.css"
            || dirs.iter().any(|d| file.starts_with(d)))
}

/// May a paired screen do this?
pub(super) fn for_screens(m: &Method, path: &str) -> bool {
    if !is_read(m) {
        return m == Method::POST && SCREEN_WRITES.contains(&path);
    }
    SCREEN_READS.contains(&path)
        || !path.starts_with("/api/") && !is_control_page(path) && !people_only(m, path)
}

/// Anything that would give a thief at an open browser permanent access or data to take away, and
/// connecting or disconnecting a calendar. Not the switches of the plugins: they give no access,
/// erase nothing, and the next click undoes them.
pub(super) fn needs_fresh(m: &Method, path: &str) -> bool {
    m == Method::POST && path == SCREENS
        || m == Method::POST && path.starts_with(CLIENT)
        || path.starts_with("/api/v1/backup/")
        || m == Method::POST && [CONNECTIONS, OUTLOOK].contains(&path)
        || m == Method::DELETE && path.starts_with(CONNECTIONS)
        || path == CONNECT_CALENDAR
}

/// The table of this file in words, for the reviewed list of the plugins' routes.
#[cfg(test)]
pub(crate) fn who_may(m: &Method, path: &str) -> String {
    if is_open(m, path) {
        return "everyone".into();
    }
    let owner = match needs_fresh(m, path) {
        true => "owner after a recent password check",
        false => "owner",
    };
    let key = (!people_only(m, path)).then_some("API key");
    let screen = for_screens(m, path).then_some("screen");
    let all = [Some(owner), key, screen];
    all.into_iter().flatten().collect::<Vec<_>>().join(", ")
}
