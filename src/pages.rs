//! The HTML pages, put together from the embedded files ([`crate::assets`]) when they are asked for:
//! in the chosen language, font and color, and without the parts of plugins that are off. What a
//! page then does is up to its scripts in `web/`.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use axum::extract::State;
use axum::http::{header, HeaderMap, HeaderValue};
use axum::response::{IntoResponse, Response};
use parking_lot::Mutex;

use crate::appearance::{page_html, Accent, Appearance, FONTS};
use crate::assets::{
    answer, asset_rev, content_type, dev_dir, embedded, etag_of, serve_asset, CachePolicy,
};
use crate::{i18n, AppState};

/// The wall display: its language is part of the settings.
pub(crate) async fn page_index(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let lang = st.settings.read().screen_language.clone();
    html_page(
        &st,
        &headers,
        "index.html",
        &lang,
        Appearance::of(&st.db).screens,
        Accent::default(),
    )
}

pub(crate) async fn manifest(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let lang = st.settings.read().screen_language.clone();
    html_page(
        &st,
        &headers,
        "manifest.webmanifest",
        &lang,
        "",
        Accent::default(),
    )
}

/// The document behind all pages of the web app (addresses in router.rs). Its `showPage`
/// decides which one is visible.
pub(crate) async fn page_app(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let lang = st.settings.read().language.clone();
    let look = Appearance::of(&st.db);
    html_page(
        &st,
        &headers,
        "settings/app.html",
        &lang,
        look.app,
        look.accent,
    )
}

/// Before login the choice remembered in the browser applies, otherwise the browser's language.
pub(crate) async fn page_login(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let look = Appearance::of(&st.db);
    html_page(&st, &headers, "login.html", "", look.app, look.accent)
}

pub(crate) async fn page_start(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let lang = st.settings.read().language.clone();
    let look = Appearance::of(&st.db);
    html_page(&st, &headers, "start.html", &lang, look.app, look.accent)
}

/// Serves an HTML page in the chosen language ([`i18n::fill`]), font ([`page_html`]) and color,
/// without the parts of plugins that are off ([`plugin_parts`]) and with revisioned links
/// ([`with_rev`]). Each variant is built on first use and kept. Empty `lang` = language of the
/// browser.
fn html_page(
    st: &AppState,
    headers: &HeaderMap,
    rel: &'static str,
    lang: &str,
    font: &'static str,
    accent: Accent,
) -> Response {
    type Pages = HashMap<(&'static str, &'static str, &'static str, String), &'static str>;
    static PAGES: OnceLock<Mutex<Pages>> = OnceLock::new();
    let lang = i18n::language(lang, headers);
    let off = st.plugins.off();
    let build = |read: &dyn Fn(&str) -> String| {
        let texts = i18n::parse(&read(&format!("settings/js/i18n/{lang}.js")));
        let html = plugin_parts(&read(rel), off);
        page_html(rel, &i18n::fill(&html, lang, &texts), font)
    };
    if let Some(dir) = dev_dir() {
        let kind = [
            (header::CONTENT_TYPE, content_type(rel)),
            (header::CACHE_CONTROL, "no-store"),
        ];
        let html = build(&|rel| dev_text(&dir, rel));
        return (kind, accent.page(html.into())).into_response();
    }
    // A few pages times the languages times the fonts, and the plugins are fixed at start-up, so
    // each may live forever.
    let html = *PAGES
        .get_or_init(Default::default)
        .lock()
        .entry((rel, lang, font, off.into()))
        .or_insert_with(|| Box::leak(with_rev(&build(&embedded)).into_boxed_str()));
    match accent.page(html.into()) {
        Cow::Borrowed(html) => serve_asset(headers, rel, html.as_bytes(), CachePolicy::Revalidate),
        Cow::Owned(html) => {
            let ct = HeaderValue::from_static(content_type(rel));
            let etag = etag_of(html.as_bytes());
            answer(headers, ct, html.into(), etag, CachePolicy::Revalidate)
        }
    }
}

/// Dev mode: the file from disk, otherwise embedded as in [`serve_asset`], so a forgotten,
/// empty directory does not produce empty pages.
fn dev_text(dir: &std::path::Path, rel: &str) -> String {
    std::fs::read_to_string(dir.join(rel)).unwrap_or_else(|_| embedded(rel))
}

/// Start and end of a part of a page that belongs to a plugin: `<!--plugin weather-->` …
/// `<!--/plugin-->`. With `without` instead of `plugin` it stands in for the plugin while that is
/// off, such as another title.
const OPEN: &str = "<!--plugin ";
const INSTEAD: &str = "<!--without ";
const CLOSE: &str = "<!--/plugin-->";

/// Leaves out the parts of plugins that are off and names those in `<html data-off="…">` for the
/// scripts. With everything on, only the marks disappear.
pub(crate) fn plugin_parts(html: &str, off: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(at) = [OPEN, INSTEAD].iter().filter_map(|m| rest.find(m)).min() {
        out += &rest[..at];
        let (mark, part) = rest[at..].split_once("-->").expect("mark is closed");
        let (inner, after) = part.split_once(CLOSE).expect("part is closed");
        let is_off = |id| off.split(' ').any(|o| o == id);
        let shown = match mark.strip_prefix(OPEN) {
            Some(id) => !is_off(id),
            None => is_off(&mark[INSTEAD.len()..]),
        };
        if shown {
            out += inner;
        }
        rest = after;
    }
    out += rest;
    match off {
        "" => out,
        off => out.replacen("<html ", &format!("<html data-off=\"{off}\" "), 1),
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{build_request, request, send, TestApp};
    use axum::http::{Method, StatusCode};

    #[test]
    fn dev_mode_with_empty_directory_serves_the_embedded_pages() {
        let dir = std::env::temp_dir().join("pidash-dev-static-does-not-exist");
        for page in ["login.html", "index.html", "settings/js/i18n/de.js"] {
            assert!(dev_text(&dir, page).len() > 1000, "{page}");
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
        let all: Vec<_> = crate::plugins::all().iter().map(|p| p.id()).collect();
        assert_eq!(sections(&plugin_parts(html, &all.join(" "))), addresses);
        let texts = i18n::parse(include_str!("../web/settings/js/i18n/en.js"));
        let english = i18n::fill(&plugin_parts(html, ""), "en", &texts);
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

    /// A typing error in a page would otherwise show a part forever or end a request.
    #[test]
    fn marks_in_all_pages_are_valid() {
        let ids: Vec<_> = crate::plugins::all().iter().map(|p| p.id()).collect();
        let mut n = 0;
        for file in [
            "index.html",
            "login.html",
            "start.html",
            "settings/app.html",
            "manifest.webmanifest",
        ] {
            let html = std::fs::read_to_string(format!("web/{file}")).unwrap();
            let html = html.replace(INSTEAD, OPEN);
            for part in html.split(OPEN).skip(1) {
                let (id, part) = part.split_once("-->").expect(file);
                assert!(ids.contains(&id), "{file}: unknown plugin {id}");
                assert_eq!(
                    part.matches(CLOSE).count(),
                    1,
                    "{file}: {id} is not closed or nested"
                );
                n += 1;
            }
            assert_eq!(
                html.matches(OPEN).count(),
                html.matches(CLOSE).count(),
                "{file}"
            );
        }
        assert!(n > 0);
    }

    #[test]
    fn only_the_parts_of_disabled_plugins_disappear() {
        let html =
            "<html lang=\"de\">a<!--plugin x-->b<!--/plugin-->c<!--plugin y-->d<!--/plugin-->";
        assert_eq!(plugin_parts(html, ""), "<html lang=\"de\">abcd");
        assert_eq!(
            plugin_parts(html, "x"),
            "<html data-off=\"x\" lang=\"de\">acd"
        );
        assert_eq!(
            plugin_parts(html, "x y"),
            "<html data-off=\"x y\" lang=\"de\">ac"
        );
        let html = "a<!--without x-->b<!--/plugin--><!--plugin x-->c<!--/plugin-->d";
        assert_eq!(
            (plugin_parts(html, ""), plugin_parts(html, "x")),
            ("acd".into(), "abd".into())
        );
    }

    /// The core alone: no plugin, no display, no speaker, no hub.
    #[tokio::test]
    async fn without_plugins_every_page_opens() {
        let app = TestApp::without_plugins();
        for page in [
            "/",
            "/home",
            "/listen",
            "/devices",
            "/settings",
            "/start",
            "/login",
        ] {
            let (status, body) = request(&app.router, Method::GET, page, None).await;
            assert_eq!(status, StatusCode::OK, "{page}");
            let html = body.as_str().unwrap();
            assert!(html.contains("data-off=\""), "{page}");
            for mark in [OPEN, INSTEAD, CLOSE] {
                assert!(!html.contains(mark), "{page}");
            }
        }
        for path in [
            "/api/today",
            "/api/weather",
            "/api/v1/sunrise",
            "/api/appointments",
            "/api/v1/profile/connections",
            "/api/v1/profile/outlook",
            "/login/google/calendar",
            "/login/google/callback",
            "/api/v1/climate",
            "/api/v1/motion",
            "/api/v1/youtube/search?q=jazz",
        ] {
            let (status, _) = request(&app.router, Method::GET, path, None).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        }
        assert!(app.state.plugins.greetings(&app.state).is_empty());
        assert!(app.state.plugins.tasks(&app.state).is_empty());
        assert!(app.state.plugins.problems(&app.state).is_empty());
    }
}
