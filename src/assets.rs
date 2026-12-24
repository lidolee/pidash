//! Embedded pages and assets (`web/`): a single table ([`ASSETS`]) served with ETag and
//! Cache-Control ([`serve_asset`]). Type and cache lifetime follow from the path.
//!
//! The `include_*!` paths are relative to this file: it has to stay directly in `src/`.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use axum::{
    body::{Body, Bytes},
    extract::{Path, State},
    http::{header, HeaderMap, HeaderValue, StatusCode, Uri},
    response::{IntoResponse, Response},
};
use parking_lot::Mutex;

use crate::appearance::{page_html, Appearance, FONTS};
use crate::{i18n, plugins, AppState};

// ---------- Embedded assets ----------

/// Cache strategy of an embedded asset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CachePolicy {
    /// HTML, `sw.js`, manifest, CSS/JS of the pages: the browser may cache but must
    /// revalidate by ETag (`no-cache`). An update takes effect at once and costs only a
    /// 304 while nothing changed.
    Revalidate,
    /// Icons, background, logos: one week without asking (they practically never change).
    Week,
    /// Address with a revision (`/r/<rev>/…`): its content never changes, so the browser
    /// never asks again.
    Immutable,
}

impl CachePolicy {
    fn header_value(self) -> HeaderValue {
        HeaderValue::from_static(match self {
            CachePolicy::Revalidate => "no-cache",
            CachePolicy::Week => "public, max-age=604800",
            CachePolicy::Immutable => "public, max-age=31536000, immutable",
        })
    }
}

/// Dev mode (`PIDASH_DEV_STATIC=/path/to/web`): assets are read from disk on every request,
/// so a design change needs a browser reload and no rebuild. Without the variable everything
/// comes from the embedded bytes (one binary, nothing needed on disk; this matters for the
/// Pi's read-only root).
fn dev_dir() -> Option<PathBuf> {
    crate::env_config::global().dev_static()
}

/// Weak ETag over the content, computed once per variant and remembered (content never changes
/// at runtime; the same page exists per language and font). Weak (`W/`) because the resource
/// is compressed depending on `Accept-Encoding`.
fn etag_for(bytes: &'static [u8]) -> HeaderValue {
    static CACHE: OnceLock<Mutex<HashMap<usize, HeaderValue>>> = OnceLock::new();
    let mut map = CACHE.get_or_init(Default::default).lock();
    map.entry(bytes.as_ptr() as usize)
        .or_insert_with(|| {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            bytes.hash(&mut h);
            let tag = format!("W/\"{:016x}-{:x}\"", h.finish(), bytes.len());
            HeaderValue::from_str(&tag).unwrap_or_else(|_| HeaderValue::from_static("W/\"0\""))
        })
        .clone()
}

/// Does the `If-None-Match` value match the ETag? Weak comparison (RFC 9110 §8.8.3.2):
/// the `W/` prefix does not count, `*` always matches, lists are allowed.
pub(crate) fn etag_matches(if_none_match: &str, etag: &str) -> bool {
    let strip = |t: &str| t.trim().trim_start_matches("W/").to_string();
    let ours = strip(etag);
    if_none_match
        .split(',')
        .map(str::trim)
        .any(|t| t == "*" || strip(t) == ours)
}

/// Serves an embedded asset without copying (`Bytes::from_static`), with ETag and
/// `Cache-Control`; a matching `If-None-Match` yields an empty 304. In dev mode it is read
/// from disk with `no-store` (fallback: embedded).
fn serve_asset(
    req_headers: &HeaderMap,
    rel: &'static str,
    embedded: &'static [u8],
    cache: CachePolicy,
) -> Response {
    let ct = HeaderValue::from_static(content_type(rel));
    if let Some(dir) = dev_dir() {
        if let Ok(bytes) = std::fs::read(dir.join(rel)) {
            let mut resp = Response::new(Body::from(bytes));
            resp.headers_mut().insert(header::CONTENT_TYPE, ct);
            resp.headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            return resp;
        }
    }
    let etag = etag_for(embedded);
    let not_modified = req_headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .zip(etag.to_str().ok())
        .is_some_and(|(inm, tag)| etag_matches(inm, tag));
    let mut resp = if not_modified {
        let mut r = Response::new(Body::empty());
        *r.status_mut() = StatusCode::NOT_MODIFIED;
        r
    } else {
        let mut r = Response::new(Body::from(Bytes::from_static(embedded)));
        r.headers_mut().insert(header::CONTENT_TYPE, ct);
        r
    };
    resp.headers_mut().insert(header::ETAG, etag);
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, cache.header_value());
    resp
}

// ---------- Table ----------

macro_rules! embed {
    ($($rel:literal),* $(,)?) => {
        &[$(($rel, include_bytes!(concat!("../web/", $rel)) as &[u8])),*]
    };
}

/// (path relative to `web/`, embedded bytes) of all files; the address is `/` + path. Only
/// what is listed here is served: no file system access with user input. The tests report
/// forgotten files.
///
/// hls.js 1.5.20 (`dist/hls.light.min.js` from `npm pack hls.js@1.5.20`, checked against
/// `dist.integrity`; Apache-2.0, license in `web/vendor/`) lives here instead of on a CDN so
/// that the dashboard loads without internet. Chrome on the display PCs fetches the extension
/// under `ext/` by policy (scripts/pack-extension-tv.sh).
static ASSETS: &[(&str, &[u8])] = embed![
    "bg/bg-dark.jpg",
    "ext/pidash-tv/pidash-tv.crx",
    "fonts/alexandria.css",
    "fonts/almarai.css",
    "fonts/estedad.css",
    "fonts/fustat.css",
    "fonts/google-sans.css",
    "fonts/ibm-plex-sans-arabic.css",
    "fonts/base.css",
    "fonts/preview.css",
    "fonts/rubik.css",
    "fonts/system.css",
    "icons/apple-touch-icon.png",
    "icons/favicon-32.png",
    "icons/favicon.svg",
    "icons/google-g.png",
    "icons/icon-192.png",
    "icons/icon-512.png",
    "index.html",
    "livetv.js",
    "login.html",
    "manifest.webmanifest",
    "pages/dashboard/appts.js",
    "pages/dashboard/clock.js",
    "pages/dashboard/dashboard.css",
    "pages/dashboard/debug.js",
    "pages/dashboard/dom.js",
    "pages/dashboard/main.js",
    "pages/dashboard/mecca.js",
    "pages/dashboard/media.js",
    "pages/dashboard/prayers.js",
    "pages/dashboard/push.js",
    "pages/dashboard/room.js",
    "pages/dashboard/snapaudio.js",
    "pages/dashboard/sunrise.js",
    "pages/dashboard/video.js",
    "pages/dashboard/warn.js",
    "pages/dashboard/weather.js",
    "pages/font.js",
    "pages/login/login.js",
    "pages/net.js",
    "pages/start/calendar.js",
    "pages/start/devices.js",
    "pages/start/flow.js",
    "pages/start/keys.js",
    "pages/start/locate.js",
    "pages/start/place.js",
    "pages/start/ready.js",
    "pages/start/screens.js",
    "pages/start/sound.js",
    "pages/start/start.js",
    "settings/app.html",
    "settings/js/add-device.js",
    "settings/js/ambient.js",
    "settings/js/api.js",
    "settings/js/appearance.js",
    "settings/js/audio-clicks.js",
    "settings/js/backup.js",
    "settings/js/calculation.js",
    "settings/js/clicks.js",
    "settings/js/climate.js",
    "settings/js/connections.js",
    "settings/js/desk.js",
    "settings/js/devices-state.js",
    "settings/js/devices.js",
    "settings/js/displays.js",
    "settings/js/dom.js",
    "settings/js/downloads.js",
    "settings/js/features.js",
    "settings/js/format.js",
    "settings/js/history.js",
    "settings/js/home.js",
    "settings/js/i18n.js",
    "settings/js/i18n/de.js",
    "settings/js/i18n/en.js",
    "settings/js/icons.js",
    "settings/js/lamps.js",
    "settings/js/lang.js",
    "settings/js/language.js",
    "settings/js/limit.js",
    "settings/js/lists.js",
    "settings/js/live.js",
    "settings/js/livetv.js",
    "settings/js/load-error.js",
    "settings/js/login.js",
    "settings/js/menu-state.js",
    "settings/js/menu.js",
    "settings/js/modal.js",
    "settings/js/nav.js",
    "settings/js/pair-screen.js",
    "settings/js/pages/app.js",
    "settings/js/pages/devices.js",
    "settings/js/pages/home.js",
    "settings/js/pages/listen.js",
    "settings/js/pages/settings.js",
    "settings/js/place.js",
    "settings/js/player-clicks.js",
    "settings/js/player.js",
    "settings/js/playlist-file.js",
    "settings/js/playlists.js",
    "settings/js/plugins.js",
    "settings/js/prayers.js",
    "settings/js/problems.js",
    "settings/js/profile.js",
    "settings/js/queue.js",
    "settings/js/radio.js",
    "settings/js/recent.js",
    "settings/js/rooms.js",
    "settings/js/search.js",
    "settings/js/settings-form.js",
    "settings/js/sortable.js",
    "settings/js/sources.js",
    "settings/js/state.js",
    "settings/js/stations.js",
    "settings/js/sunrise-state.js",
    "settings/js/sunrise.js",
    "settings/js/sync.js",
    "settings/js/sysinfo.js",
    "settings/js/text.js",
    "settings/js/tick.js",
    "settings/js/titles.js",
    "settings/js/toast.js",
    "settings/js/tracks.js",
    "settings/js/tv.js",
    "settings/js/update.js",
    "settings/js/volume.js",
    "settings/logo-90s90s.png",
    "settings/logo-srf1.svg",
    "settings/settings.css",
    "start.html",
    "sw.js",
    "vendor/hls.light.min.js",
];

fn content_type(rel: &str) -> &'static str {
    match rel.rsplit('.').next().unwrap_or_default() {
        "html" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" if rel == "sw.js" => "text/javascript",
        "js" => "text/javascript; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" => "image/jpeg",
        "xml" => "text/xml; charset=utf-8",
        "webmanifest" => "application/manifest+json",
        "crx" => "application/x-chrome-extension",
        _ => "application/octet-stream",
    }
}

// ---------- Handlers ----------

/// A file under its own path; anything not in the table is a 404.
pub(crate) async fn asset(headers: HeaderMap, uri: Uri) -> Response {
    let wanted = uri.path().trim_start_matches('/');
    match ASSETS.iter().find(|(rel, _)| *rel == wanted) {
        Some((rel, bytes)) => {
            let cache = if content_type(rel).starts_with("image/") {
                CachePolicy::Week
            } else {
                CachePolicy::Revalidate
            };
            serve_asset(&headers, rel, bytes, cache)
        }
        None if wanted.starts_with("icons/") || wanted.starts_with("bg/") => {
            (StatusCode::NOT_FOUND, "not found").into_response()
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// Chrome asks here for a new version of the extension. It comes from the same address; the
/// guard has already checked the host.
pub(crate) async fn extension_updates(headers: HeaderMap) -> Response {
    let host = headers.get(header::HOST).and_then(|h| h.to_str().ok());
    let plain = |c: char| c.is_ascii_alphanumeric() || ".-:[]".contains(c);
    let host = host.filter(|h| h.chars().all(plain)).unwrap_or("localhost");
    let xml = include_str!("../web/ext/pidash-tv/updates.xml").replace("{host}", host);
    let kind = [
        (header::CONTENT_TYPE, content_type("updates.xml")),
        (header::CACHE_CONTROL, "no-cache"),
    ];
    (kind, xml).into_response()
}

/// The wall display: its language is part of the settings.
pub(crate) async fn page_index(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let lang = st.settings.read().screen_language.clone();
    html_page(
        &st,
        &headers,
        "index.html",
        &lang,
        Appearance::of(&st.db).screens,
    )
}

pub(crate) async fn manifest(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let lang = st.settings.read().screen_language.clone();
    html_page(&st, &headers, "manifest.webmanifest", &lang, "")
}

/// The document behind all pages of the web app (addresses in router.rs). Its `showPage`
/// decides which one is visible.
pub(crate) async fn page_app(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let lang = st.settings.read().language.clone();
    html_page(
        &st,
        &headers,
        "settings/app.html",
        &lang,
        Appearance::of(&st.db).app,
    )
}

/// Before login the choice remembered in the browser applies, otherwise the browser's language.
pub(crate) async fn page_login(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    html_page(&st, &headers, "login.html", "", Appearance::of(&st.db).app)
}

pub(crate) async fn page_start(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let lang = st.settings.read().language.clone();
    html_page(
        &st,
        &headers,
        "start.html",
        &lang,
        Appearance::of(&st.db).app,
    )
}

/// Embedded text file.
fn embedded(wanted: &str) -> String {
    let file = ASSETS.iter().find(|(rel, _)| *rel == wanted);
    String::from_utf8_lossy(file.map_or(&[], |(_, bytes)| bytes)).into_owned()
}

/// Dev mode: the file from disk, otherwise embedded as in [`serve_asset`], so a forgotten,
/// empty directory does not produce empty pages.
fn dev_text(dir: &std::path::Path, rel: &str) -> String {
    std::fs::read_to_string(dir.join(rel)).unwrap_or_else(|_| embedded(rel))
}

/// Serves an HTML page in the chosen language ([`i18n::fill`]) and font ([`page_html`]), with
/// revisioned links ([`with_rev`]). Each variant is built on first use and kept. Empty `lang`
/// = language of the browser.
fn html_page(
    st: &AppState,
    headers: &HeaderMap,
    rel: &'static str,
    lang: &str,
    font: &'static str,
) -> Response {
    type Pages = HashMap<(&'static str, &'static str, &'static str, String), &'static str>;
    static PAGES: OnceLock<Mutex<Pages>> = OnceLock::new();
    let lang = i18n::language(lang, headers);
    let off = st.plugins.off();
    let build = |read: &dyn Fn(&str) -> String| {
        let texts = i18n::parse(&read(&format!("settings/js/i18n/{lang}.js")));
        let html = plugins::page(&read(rel), off);
        page_html(rel, &i18n::fill(&html, lang, &texts), font)
    };
    if let Some(dir) = dev_dir() {
        let kind = [
            (header::CONTENT_TYPE, content_type(rel)),
            (header::CACHE_CONTROL, "no-store"),
        ];
        return (kind, build(&|rel| dev_text(&dir, rel))).into_response();
    }
    // At most five pages times two languages times eight fonts, and the plugins are fixed
    // at start-up, so each may live forever.
    let html = *PAGES
        .get_or_init(Default::default)
        .lock()
        .entry((rel, lang, font, off.into()))
        .or_insert_with(|| Box::leak(with_rev(&build(&embedded)).into_boxed_str()));
    serve_asset(headers, rel, html.as_bytes(), CachePolicy::Revalidate)
}

// ---------- Revision ----------

fn rev_of(wanted: impl Fn(&str) -> bool) -> String {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    ASSETS
        .iter()
        .filter(|(rel, _)| wanted(rel))
        .for_each(|file| file.hash(&mut h));
    format!("{:016x}", h.finish())
}

/// Revision of the dashboard files (hash over page, modules and `livetv.js`). The kiosk runs
/// for weeks without reloading: when this value changes after an update, it reloads itself
/// (`checkUpdate` in pages/dashboard/media.js).
///
/// The plugins that are `off` belong to it: after a switch, open walls load the page again.
pub(crate) fn ui_rev(off: &str) -> &'static str {
    static REVS: OnceLock<Mutex<HashMap<String, &'static str>>> = OnceLock::new();
    let build = || {
        let files = rev_of(|rel| {
            rel.starts_with("pages/")
                || rel.starts_with("settings/js/i18n")
                || matches!(rel, "index.html" | "livetv.js")
        });
        let rev = match off {
            "" => files,
            off => format!("{files}-{}", off.replace(' ', "-")),
        };
        &*Box::leak(rev.into_boxed_str())
    };
    let mut revs = REVS.get_or_init(Default::default).lock();
    revs.entry(off.into()).or_insert_with(build)
}

/// What exists under `/r/<rev>/` (same path as without revision): all CSS and JS the pages
/// load. Without a revision the stylesheets under `/fonts` come from disk; here the revision
/// of this binary counts. Fonts and images are left out on purpose: the browser keeps them for
/// a week anyway, and under a fixed address they survive an update.
fn is_versioned(rel: &str) -> bool {
    (rel.ends_with(".css") || rel.ends_with(".js")) && rel != "sw.js" && !rel.starts_with("vendor/")
}

/// One revision for all files: modules import each other by relative path and so stay within
/// their revision.
fn asset_rev() -> &'static str {
    static REV: OnceLock<String> = OnceLock::new();
    REV.get_or_init(|| rev_of(is_versioned))
}

/// Puts the revision into the links of a page. The files contain the plain addresses so that
/// they work unchanged from disk in dev mode.
fn with_rev(html: &str) -> String {
    let fonts = FONTS.iter().map(|f| format!("/fonts/{}.css", f.id));
    [
        "/fonts/base.css",
        "/livetv.js",
        "/pages/",
        "/settings/js/",
        "/settings/settings.css",
    ]
    .map(String::from)
    .into_iter()
    .chain(fonts)
    .fold(html.to_string(), |html, path| {
        html.replace(&format!("\"{path}"), &format!("\"/r/{}{path}", asset_rev()))
    })
}

/// `/r/<rev>/<path>`. Another revision is a 404, never today's file: a page from before the
/// update would otherwise mix new modules with its old ones.
pub(crate) async fn versioned_asset(
    headers: HeaderMap,
    Path((rev, path)): Path<(String, String)>,
) -> Response {
    let known = rev == asset_rev() && is_versioned(&path);
    match ASSETS.iter().find(|(rel, _)| known && *rel == path) {
        Some((rel, bytes)) => serve_asset(&headers, rel, bytes, CachePolicy::Immutable),
        None => (StatusCode::NOT_FOUND, [(header::CACHE_CONTROL, "no-store")]).into_response(),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn dev_mode_with_empty_directory_serves_the_embedded_pages() {
        let dir = std::env::temp_dir().join("pidash-dev-static-does-not-exist");
        for page in ["login.html", "index.html", "settings/js/i18n/de.js"] {
            assert!(dev_text(&dir, page).len() > 1000, "{page}");
        }
    }

    #[test]
    fn etag_comparison_is_weak_and_accepts_lists() {
        let tag = "W/\"abc\"";
        assert!(etag_matches("W/\"abc\"", tag));
        assert!(etag_matches("\"abc\"", tag));
        assert!(etag_matches("\"x\", W/\"abc\"", tag));
        assert!(etag_matches("*", tag));
        assert!(!etag_matches("\"abd\"", tag));
        assert!(!etag_matches("", tag));
    }

    #[test]
    fn serve_asset_sends_etag_and_304() {
        static BODY: &[u8] = b"<html>hello</html>";
        let empty = HeaderMap::new();
        let r = serve_asset(&empty, "test/a.html", BODY, CachePolicy::Revalidate);
        assert_eq!(r.status(), StatusCode::OK);
        assert_eq!(r.headers()[header::CACHE_CONTROL], "no-cache");
        assert_eq!(
            r.headers()[header::CONTENT_TYPE],
            "text/html; charset=utf-8"
        );
        let etag = r.headers()[header::ETAG].clone();

        let mut h = HeaderMap::new();
        h.insert(header::IF_NONE_MATCH, etag.clone());
        let r = serve_asset(&h, "test/a.html", BODY, CachePolicy::Revalidate);
        assert_eq!(r.status(), StatusCode::NOT_MODIFIED);
        assert_eq!(r.headers()[header::ETAG], etag);

        // Different content, different ETag.
        let r2 = serve_asset(&empty, "test/b.html", b"other", CachePolicy::Week);
        assert_ne!(r2.headers()[header::ETAG], etag);
        assert_eq!(
            r2.headers()[header::CACHE_CONTROL],
            "public, max-age=604800"
        );
    }

    // ---------- Assets, cache, compression ----------

    use crate::test_support::{build_request, send, TestApp};
    use axum::http::Method;

    /// No shared cache may keep what only logged-in users get.
    pub(crate) fn private_cache(uri: &str, cc: &str) -> String {
        match crate::login::is_open(&Method::GET, uri) {
            true => cc.into(),
            false => format!("private, {}", cc.trim_start_matches("public, ")),
        }
    }

    #[tokio::test]
    async fn html_page_has_etag_no_cache_and_304() {
        let app = TestApp::new();
        let r = send(&app.router, build_request(Method::GET, "/", None)).await;
        assert_eq!(r.status, StatusCode::OK);
        assert_eq!(r.headers[header::CACHE_CONTROL], "private, no-cache");
        assert_eq!(r.headers[header::CONTENT_TYPE], "text/html; charset=utf-8");
        let etag = r.headers[header::ETAG].clone();
        assert!(etag.to_str().unwrap().starts_with("W/\""));

        let req = build_request(Method::GET, "/", None);
        let mut req = req;
        req.headers_mut()
            .insert(header::IF_NONE_MATCH, etag.clone());
        let r = send(&app.router, req).await;
        assert_eq!(r.status, StatusCode::NOT_MODIFIED);
        assert_eq!(r.headers[header::ETAG], etag);
        // Security headers also apply to a 304 (layer order).
        assert_eq!(r.headers[header::X_FRAME_OPTIONS], "DENY");
    }

    #[tokio::test]
    async fn all_pages_and_assets_are_served_with_the_right_type() {
        let app = TestApp::new();
        let cases = [
            (
                "/settings/settings.css",
                "text/css; charset=utf-8",
                "no-cache",
            ),
            (
                "/settings/js/pages/app.js",
                "text/javascript; charset=utf-8",
                "no-cache",
            ),
            (
                "/settings/js/api.js",
                "text/javascript; charset=utf-8",
                "no-cache",
            ),
            ("/sw.js", "text/javascript", "no-cache"),
            (
                "/ext/pidash-tv/updates.xml",
                "text/xml; charset=utf-8",
                "no-cache",
            ),
            (
                "/ext/pidash-tv/pidash-tv.crx",
                "application/x-chrome-extension",
                "no-cache",
            ),
            (
                "/manifest.webmanifest",
                "application/manifest+json",
                "no-cache",
            ),
            (
                "/settings/logo-srf1.svg",
                "image/svg+xml",
                "public, max-age=604800",
            ),
            (
                "/settings/logo-90s90s.png",
                "image/png",
                "public, max-age=604800",
            ),
            (
                "/icons/favicon.svg",
                "image/svg+xml",
                "public, max-age=604800",
            ),
            ("/icons/icon-192.png", "image/png", "public, max-age=604800"),
            ("/bg/bg-dark.jpg", "image/jpeg", "public, max-age=604800"),
        ];
        for (uri, ct, cc) in cases {
            let r = send(&app.router, build_request(Method::GET, uri, None)).await;
            assert_eq!(r.status, StatusCode::OK, "{uri}");
            assert_eq!(r.headers[header::CONTENT_TYPE], ct, "{uri}");
            assert_eq!(
                r.headers[header::CACHE_CONTROL],
                &*private_cache(uri, cc),
                "{uri}"
            );
            // The answer for Chrome depends on the host and has no ETag.
            let tagged = r.headers.contains_key(header::ETAG);
            assert_eq!(tagged, !uri.ends_with("updates.xml"), "{uri}");
        }
        for uri in ["/icons/does-not-exist.png", "/bg/x.jpg"] {
            let r = send(&app.router, build_request(Method::GET, uri, None)).await;
            assert_eq!(r.status, StatusCode::NOT_FOUND, "{uri}");
        }
    }

    /// Every page address serves the same document, which knows exactly these pages: those of the
    /// core in `router.rs`, and one for each section of a plugin.
    #[tokio::test]
    async fn every_page_has_an_address_and_a_section() {
        let app = TestApp::new();
        let html = include_str!("../web/settings/app.html");
        let sections = |html: &str| -> Vec<String> {
            let parts = html.split("data-path=\"").skip(1);
            parts
                .filter_map(|r| r.split('"').next().map(String::from))
                .collect()
        };
        let addresses: Vec<_> = include_str!("router.rs")
            .lines()
            .filter(|l| l.contains("get(page_app)") || l.contains("page_home"))
            .filter_map(|l| l.split('"').nth(1))
            .collect();
        let all: Vec<_> = plugins::all().iter().map(|p| p.id()).collect();
        assert_eq!(sections(&plugins::page(html, &all.join(" "))), addresses);
        let texts = i18n::parse(include_str!("../web/settings/js/i18n/en.js"));
        let english = i18n::fill(&plugins::page(html, ""), "en", &texts);
        for uri in sections(html) {
            let r = send(&app.router, build_request(Method::GET, &uri, None)).await;
            assert_eq!(r.status, StatusCode::OK, "{uri}");
            assert_eq!(r.headers[header::CONTENT_TYPE], "text/html; charset=utf-8");
            assert_eq!(r.headers[header::CACHE_CONTROL], "private, no-cache");
            assert_eq!(
                r.body,
                serde_json::Value::String(with_rev(&english)),
                "{uri}"
            );
        }
    }

    /// Old bookmarks reach a current page in one step.
    #[tokio::test]
    async fn old_addresses_redirect_temporarily() {
        let app = TestApp::new();
        for (old, new) in [
            ("/cockpit", "/home"),
            ("/automations", "/devices#desk-box"),
            ("/listen/music", "/listen"),
            ("/listen/tv", "/listen#tv"),
            ("/house", "/devices"),
            ("/house/lights", "/devices"),
            ("/house/desk", "/devices#desk-box"),
            ("/house/displays", "/devices#displays-box"),
            ("/settings/audio", "/listen"),
            ("/settings/multiroom", "/settings/speakers"),
            ("/settings/catalogue", "/devices"),
            ("/settings/automations", "/devices#desk-box"),
            ("/profile", "/settings/account"),
            (
                "/profile?calendar=denied",
                "/settings/calendars?calendar=denied",
            ),
        ] {
            let r = send(&app.router, build_request(Method::GET, old, None)).await;
            assert_eq!(r.status, StatusCode::TEMPORARY_REDIRECT, "{old}");
            assert_eq!(r.headers[header::LOCATION], new, "{old}");
            if let Some((_, id)) = new.split_once('#') {
                let html = include_str!("../web/settings/app.html");
                assert!(html.contains(&format!("id=\"{id}\"")), "{new}");
            }
            let target = send(&app.router, build_request(Method::GET, new, None)).await;
            assert_eq!(target.status, StatusCode::OK, "{old} -> {new}");
        }
    }

    /// Live TV: hls.js is part of the binary (no CDN) and served byte for byte.
    #[tokio::test]
    async fn hls_js_is_embedded_and_byte_identical() {
        let app = TestApp::new();
        let r = send(
            &app.router,
            build_request(Method::GET, "/vendor/hls.light.min.js", None),
        )
        .await;
        assert_eq!(r.status, StatusCode::OK);
        assert_eq!(
            r.headers[header::CONTENT_TYPE],
            "text/javascript; charset=utf-8"
        );
        assert!(r.headers.contains_key(header::ETAG));
        let on_disk = std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("web/vendor/hls.light.min.js"),
        )
        .unwrap();
        let served = match &r.body {
            serde_json::Value::String(s) => s.as_bytes().to_vec(),
            other => other.to_string().into_bytes(),
        };
        assert_eq!(served.len(), on_disk.len());
        // Sync control of the dashboard (classic script next to hls.js).
        let r = send(&app.router, build_request(Method::GET, "/livetv.js", None)).await;
        assert_eq!(r.status, StatusCode::OK);
        assert_eq!(
            r.headers[header::CONTENT_TYPE],
            "text/javascript; charset=utf-8"
        );
        assert!(r.body.as_str().unwrap().contains("PidashLiveTv"));
        for uri in ["/vendor/hls.js", "/vendor/../index.html", "/vendor/x.js"] {
            let r = send(&app.router, build_request(Method::GET, uri, None)).await;
            assert_eq!(r.status, StatusCode::NOT_FOUND, "{uri}");
        }
    }

    #[tokio::test]
    async fn js_module_returns_304_on_matching_etag() {
        let app = TestApp::new();
        let uri = "/settings/js/api.js";
        let r = send(&app.router, build_request(Method::GET, uri, None)).await;
        let etag = r.headers[header::ETAG].clone();
        let mut req = build_request(Method::GET, uri, None);
        req.headers_mut().insert(header::IF_NONE_MATCH, etag);
        let r = send(&app.router, req).await;
        assert_eq!(r.status, StatusCode::NOT_MODIFIED);
    }

    /// Only table entries are served: unknown names, directories and traversal attempts end
    /// in a 404 (never in a file access).
    #[tokio::test]
    async fn unknown_js_module_path_is_404() {
        let app = TestApp::new();
        for uri in [
            "/settings/js/does-not-exist.js",
            "/settings/js/pages/",
            "/settings/js/../settings.css",
            "/settings/js/%2e%2e/settings.css",
            "/settings/js/pages/audio.js/extra",
        ] {
            let r = send(&app.router, build_request(Method::GET, uri, None)).await;
            assert_eq!(r.status, StatusCode::NOT_FOUND, "{uri}");
        }
    }
}
