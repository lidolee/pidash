//! HTTP router: all routes (pages, API, assets, directories on disk) and the middleware layers
//! in production order.

use std::sync::Arc;
use std::time::Duration;

use axum::{
    extract::{RawQuery, Request},
    http::{header, Method, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Redirect, Response},
    routing::get,
    Router,
};

use crate::assets::{asset, extension_updates, versioned_asset};
use crate::pages::{manifest, page_app, page_index, page_login, page_start};
use crate::{api, login, start, web, AppState};

/// Every request is aborted after this time. The real protection are the time limits of the
/// single calls; this one only catches what slips through. They must be shorter, otherwise a
/// handler that still waits for its answer would be cut off with a 408.
pub(crate) const REQUEST_LIMIT: Duration = Duration::from_secs(20);
const _: () = assert!(crate::tools::IN_REQUEST.as_secs() < REQUEST_LIMIT.as_secs());

/// Builds the complete HTTP router.
///
/// Separate from `main` so that the HTTP test harness (`test_support`) drives exactly the same
/// router and layers. `host_allow` is passed in instead of read from the environment here, so
/// that tests can build it without changing the environment.
pub(crate) fn build_router(state: Arc<AppState>, host_allow: Arc<web::HostAllow>) -> Router {
    let gate = Arc::new(login::Gate::of(&state));
    router_with(state, host_allow, gate)
}

/// With a given gate: the test harness logs its browser in there.
pub(crate) fn router_with(
    state: Arc<AppState>,
    host_allow: Arc<web::HostAllow>,
    gate: Arc<login::Gate>,
) -> Router {
    let env = crate::env_config::global();
    // Temporary (307): browsers remember a permanent redirect (308) forever, and after a
    // rollback it would lead nowhere.
    let to = |page: &'static str| move || async move { Redirect::temporary(page) };
    Router::new()
        .route("/", get(page_index))
        // One line per page: all serve app.html, nav.js shows the page for the address.
        .route("/home", get(start::page_home))
        .route("/listen", get(page_app))
        .route("/devices", get(page_app))
        .route("/settings", get(page_app))
        .route("/settings/prayer", get(page_app))
        .route("/settings/speakers", get(page_app))
        .route("/settings/screens", get(page_app))
        .route("/settings/devices", get(page_app))
        .route("/settings/features", get(page_app))
        .route("/settings/appearance", get(page_app))
        .route("/settings/account", get(page_app))
        .route("/settings/system", get(page_app))
        .route("/settings/help", get(page_app))
        // Former addresses (bookmarks).
        .route("/cockpit", get(to("/home")))
        .route("/automations", get(to("/devices#desk-box")))
        .route("/listen/music", get(to("/listen")))
        .route("/listen/tv", get(to("/listen#tv")))
        .route("/house", get(to("/devices")))
        .route("/house/lights", get(to("/devices")))
        .route("/house/desk", get(to("/devices#desk-box")))
        .route("/house/displays", get(to("/devices#displays-box")))
        .route("/settings/audio", get(to("/listen")))
        .route("/settings/multiroom", get(to("/settings/speakers")))
        .route("/settings/catalogue", get(to("/devices")))
        .route("/settings/automations", get(to("/devices#desk-box")))
        .route("/profile", get(old_profile))
        // A settings page that no longer exists, or whose feature is switched off.
        .route("/settings/{page}", get(old_settings_page))
        .route("/login", get(page_login))
        .route("/start", get(page_start))
        // Embedded files (table in assets.rs), address = path below web/.
        .route("/settings/settings.css", get(asset))
        .route("/settings/js/{*path}", get(asset))
        .route("/settings/logo-srf1.svg", get(asset))
        .route("/settings/logo-90s90s.png", get(asset))
        .route("/settings/logo-radio.svg", get(asset))
        .route("/pages/{*path}", get(asset))
        .route("/manifest.webmanifest", get(manifest))
        .route("/sw.js", get(asset))
        .route("/ext/pidash-tv/updates.xml", get(extension_updates))
        .route("/ext/pidash-tv/pidash-tv.crx", get(asset))
        .route("/icons/{file}", get(asset))
        .route("/bg/{file}", get(asset))
        .route("/vendor/hls.light.min.js", get(asset))
        .route("/livetv.js", get(asset))
        // The same files with a revision in the address: this is how the pages link to them.
        .route("/r/{rev}/{*path}", get(versioned_asset))
        // API (see api.rs)
        .merge(api::router())
        .merge(state.plugins.router(&state))
        .merge(api::login::router(gate.clone()))
        // Fonts from disk.
        .nest_service(
            "/fonts",
            tower_http::services::ServeDir::new(env.fonts_dir()),
        )
        // Large media (video/ambient) from disk, with HTTP range requests.
        .nest_service(
            "/media",
            tower_http::services::ServeDir::new(env.media_dir()),
        )
        // In axum, the layer added last is the outermost. This one is the innermost and runs
        // right before the handlers: `?actor=` only counts from LAN clients.
        .layer(middleware::from_fn(web::actor_guard))
        // Inside the guard, which turns `public` into `private` for logged-in users.
        .layer(middleware::from_fn(web::cache_static))
        // CSRF (same origin), optional API token, extension allowlist and login.
        .layer(middleware::from_fn_with_state(gate, web::csrf_guard))
        // Before the login: a phone should end up on "Home" afterwards, not on the wall.
        .layer(middleware::from_fn(phone_home))
        .layer(middleware::from_fn(page_without_slash))
        // gzip and br for text assets and JSON; not for SSE, media, images and fonts (see
        // `compression_layer`).
        .layer(compression_layer())
        // Host allowlist right below the security headers and before the login, so that the 421
        // responses get the security headers as well.
        .layer(middleware::from_fn_with_state(host_allow, web::host_guard))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            web::security_headers,
        ))
        // Safety net ([`REQUEST_LIMIT`]).
        //
        // TimeoutLayer simply drops the handler future and does not undo an entry already made
        // in `blinking`. That is why the blink in api::lights::blink releases its group on every
        // way out.
        .layer(tower_http::timeout::TimeoutLayer::with_status_code(
            StatusCode::REQUEST_TIMEOUT,
            REQUEST_LIMIT,
        ))
        // Request logging is outermost, so that every request is recorded with its final status
        // (including 408/421/403 of the inner layers). Only method, path and status/latency:
        // headers and query contain secrets (Cookie, Authorization, Google's one-time code).
        .layer(
            tower_http::trace::TraceLayer::new_for_http()
                .make_span_with(|req: &axum::extract::Request| {
                    tracing::info_span!(
                        "req",
                        method = %req.method(),
                        path = req.uri().path(),
                    )
                })
                .on_response(
                    |res: &axum::response::Response,
                     latency: std::time::Duration,
                     _span: &tracing::Span| {
                        // The Pi's journal is volatile (RAM, about 32 MB), and the kiosks poll
                        // every second. Successful fast responses are therefore logged at DEBUG;
                        // INFO is only for errors (status >= 400) and slow responses
                        // (>= 500 ms), so that normal traffic does not push out the useful
                        // lines.
                        let status = res.status().as_u16();
                        let latency_ms = latency.as_millis();
                        if status >= 400 || latency_ms >= 500 {
                            tracing::info!(status, latency_ms, "response");
                        } else {
                            tracing::debug!(status, latency_ms, "response");
                        }
                    },
                )
                // The default would write a second line for every 5xx.
                .on_failure(()),
        )
        .with_state(state)
}

/// The profile is now spread over several pages; `?calendar=…` is the return from Google in a
/// browser that left before the update.
async fn old_profile(RawQuery(query): RawQuery) -> Redirect {
    match query.filter(|q| q.starts_with("calendar=")) {
        Some(q) => Redirect::temporary(&format!("/settings/calendars?{q}")),
        None => Redirect::temporary("/settings/account"),
    }
}

/// An old bookmark lands on the settings. A file next to the pages is simply missing.
async fn old_settings_page(uri: axum::http::Uri) -> Response {
    match login::is_control_page(uri.path()) {
        true => Redirect::temporary("/settings").into_response(),
        false => StatusCode::NOT_FOUND.into_response(),
    }
}

/// `/settings/`, as some people and programs write it, is the page `/settings`.
async fn page_without_slash(req: Request, next: Next) -> Response {
    let uri = req.uri();
    match uri.path().strip_suffix('/') {
        Some(page) if req.method() == Method::GET && login::is_control_page(page) => {
            let query = uri.query().map(|q| format!("?{q}")).unwrap_or_default();
            Redirect::temporary(&format!("{page}{query}")).into_response()
        }
        _ => next.run(req).await,
    }
}

/// `/` is the wall, which has no buttons. Whoever types the address on a phone gets to "Home".
/// A phone that is paired or opens `/?wall` stays a wall.
async fn phone_home(req: Request, next: Next) -> Response {
    let agent = req.headers().get(header::USER_AGENT);
    let agent = agent.and_then(|v| v.to_str().ok()).unwrap_or_default();
    if req.method() == Method::GET
        && req.uri().path() == "/"
        && req.uri().query().is_none()
        && agent.contains("Mobi")
        && !agent.contains("iPad")
        && !login::has_screen_cookie(req.headers())
    {
        let headers = [
            (header::CACHE_CONTROL, "no-store"),
            (header::VARY, "User-Agent, Cookie"),
        ];
        return (headers, Redirect::temporary("/home")).into_response();
    }
    next.run(req).await
}

/// Compresses responses: gzip and Brotli according to `Accept-Encoding`.
///
/// Excluded: `text/event-stream` (SSE must flow unbuffered, otherwise events arrive in
/// bundles), audio/video (range requests, already compressed), images other than SVG and fonts
/// (`font/*`, already compressed), gRPC and responses under 32 bytes (tower-http's
/// `DefaultPredicate`). tower-http also never compresses responses with `Content-Range`, and it
/// sets `Vary: Accept-Encoding`.
fn compression_layer(
) -> tower_http::compression::CompressionLayer<impl tower_http::compression::Predicate> {
    use tower_http::compression::predicate::{DefaultPredicate, NotForContentType, Predicate};
    tower_http::compression::CompressionLayer::new()
        .gzip(true)
        .br(true)
        .compress_when(
            DefaultPredicate::new()
                .and(NotForContentType::SSE)
                .and(NotForContentType::new("audio/"))
                .and(NotForContentType::new("video/"))
                .and(NotForContentType::new("font/")),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{build_request, send, TestApp};
    use axum::http::HeaderValue;

    fn with_header(
        mut req: axum::http::Request<axum::body::Body>,
        k: header::HeaderName,
        v: &'static str,
    ) -> axum::http::Request<axum::body::Body> {
        req.headers_mut().insert(k, HeaderValue::from_static(v));
        req
    }

    /// An old bookmark of a settings page that is gone, or whose feature is switched off, lands
    /// on the settings. Files below the same address are still simply missing.
    #[tokio::test]
    async fn a_settings_page_that_is_gone_leads_to_the_settings() {
        let status = |app: &TestApp, uri: &'static str| {
            let app = app.router.clone();
            async move {
                let r = send(&app, build_request(Method::GET, uri, None)).await;
                let to = r.headers.get(header::LOCATION);
                (r.status, to.map(|v| v.to_str().unwrap().to_string()))
            }
        };
        let gone = (StatusCode::TEMPORARY_REDIRECT, Some("/settings".into()));
        let here = (StatusCode::OK, None);
        let missing = (StatusCode::NOT_FOUND, None);

        let on = TestApp::new();
        let off = TestApp::without_plugins();
        assert_eq!(status(&on, "/settings/calendars").await, here);
        assert_eq!(status(&off, "/settings/calendars").await, gone);
        assert_eq!(
            status(&off, "/settings/calendars?calendar=denied").await,
            gone
        );
        for app in [&on, &off] {
            assert_eq!(status(app, "/settings/no-such-page").await, gone);
            assert_eq!(status(app, "/settings").await, here);
            assert_eq!(status(app, "/settings/features").await, here);
            assert_eq!(status(app, "/settings/settings.css").await, here);
            assert_eq!(status(app, "/settings/app.html").await, missing);
            assert_eq!(status(app, "/settings/js/no-such-file.js").await, missing);
            assert_eq!(status(app, "/settings/no/such/page").await, missing);
            assert_eq!(status(app, "/no-such-page").await, missing);
        }
    }

    /// The wall has no buttons: a phone ends up on "Home", even without a login. Displays,
    /// tablets and any address with a query (`/?wall`, `/?kiosk=1`) show the wall.
    #[tokio::test]
    async fn phones_are_sent_to_home() {
        let app = TestApp::new();
        const PHONE: &str = "Mozilla/5.0 (Linux; Android 15; Pixel 9) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Mobile Safari/537.36";
        const IPAD: &str = "Mozilla/5.0 (iPad; CPU OS 12_5 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/12.1.2 Mobile/15E148 Safari/604.1";
        const PI: &str = "Mozilla/5.0 (X11; Linux aarch64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36";
        let get = |uri: &'static str, agent: &'static str| {
            with_header(
                build_request(Method::GET, uri, None),
                header::USER_AGENT,
                agent,
            )
        };
        let r = send(&app.router, get("/", PHONE)).await;
        assert_eq!(r.status, StatusCode::TEMPORARY_REDIRECT);
        assert_eq!(r.headers[header::LOCATION], "/home");
        assert_eq!(r.headers[header::CACHE_CONTROL], "no-store");
        let paired = "pidash_screen=x";
        for req in [
            get("/?wall", PHONE),
            get("/?kiosk=1", PHONE),
            get("/", IPAD),
            get("/", PI),
            with_header(get("/", PHONE), header::COOKIE, paired),
        ] {
            let uri = req.uri().clone();
            let r = send(&app.router, req).await;
            assert_ne!(r.status, StatusCode::TEMPORARY_REDIRECT, "{uri}");
        }
    }

    #[tokio::test]
    async fn text_assets_are_compressed_with_gzip_and_br() {
        let app = TestApp::new();
        for (accept, enc) in [("gzip", "gzip"), ("br", "br")] {
            let req = with_header(
                build_request(Method::GET, "/settings/js/pages/app.js", None),
                header::ACCEPT_ENCODING,
                accept,
            );
            let r = send(&app.router, req).await;
            assert_eq!(r.status, StatusCode::OK);
            assert_eq!(r.headers[header::CONTENT_ENCODING], enc);
            assert!(r.headers.get(header::VARY).is_some_and(|v| v
                .to_str()
                .unwrap()
                .to_ascii_lowercase()
                .contains("accept-encoding")));
        }
        // Without Accept-Encoding: uncompressed.
        let r = send(
            &app.router,
            build_request(Method::GET, "/settings/js/pages/app.js", None),
        )
        .await;
        assert!(!r.headers.contains_key(header::CONTENT_ENCODING));
    }

    #[tokio::test]
    async fn json_api_is_compressed_but_images_are_not() {
        let app = TestApp::new();
        for i in 0..40 {
            crate::db::insert_playlist(
                &app.state.db,
                &format!("pl{i}"),
                &format!("Playlist number {i}"),
                "",
            );
        }
        let req = with_header(
            build_request(Method::GET, "/api/v1/playlists", None),
            header::ACCEPT_ENCODING,
            "gzip",
        );
        let r = send(&app.router, req).await;
        assert_eq!(r.headers[header::CONTENT_ENCODING], "gzip");

        let req = with_header(
            build_request(Method::GET, "/icons/icon-512.png", None),
            header::ACCEPT_ENCODING,
            "gzip, br",
        );
        let r = send(&app.router, req).await;
        assert!(!r.headers.contains_key(header::CONTENT_ENCODING));
    }

    /// SSE must never be compressed (events would be buffered); checked against the predicate
    /// of the real `compression_layer()`.
    #[tokio::test]
    async fn sse_and_media_are_excluded_from_compression() {
        use tower::ServiceExt;
        let long = "data: x\n\n".repeat(200);
        let app = Router::new()
            .route(
                "/sse",
                get({
                    let b = long.clone();
                    move || async move { ([(header::CONTENT_TYPE, "text/event-stream")], b) }
                }),
            )
            .route(
                "/audio",
                get({
                    let b = long.clone();
                    move || async move { ([(header::CONTENT_TYPE, "audio/mpeg")], b) }
                }),
            )
            .route(
                "/json",
                get({
                    let b = long.clone();
                    move || async move { ([(header::CONTENT_TYPE, "application/json")], b) }
                }),
            )
            .layer(compression_layer());
        let enc = |path: &'static str| {
            let app = app.clone();
            async move {
                let req = axum::http::Request::builder()
                    .uri(path)
                    .header(header::ACCEPT_ENCODING, "gzip, br")
                    .body(axum::body::Body::empty())
                    .unwrap();
                let resp = app.oneshot(req).await.unwrap();
                resp.headers()
                    .get(header::CONTENT_ENCODING)
                    .map(|v| v.to_str().unwrap().to_string())
            }
        };
        assert_eq!(enc("/sse").await, None, "SSE was compressed");
        assert_eq!(enc("/audio").await, None);
        assert!(enc("/json").await.is_some());
    }
}
