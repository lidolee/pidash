//! Safety net for refactoring: pins the behaviour visible from outside.
//!
//! 1. **Route table** ([`routes`]): method and path of every route against
//!    `tests/snapshots/routes.txt`, once by scanning the source (catches added and removed
//!    routes) and once on the real router (catches what the scan cannot see, and proves the
//!    snapshot right).
//! 2. **Middleware order** ([`middleware`]): security and cache headers, compression, CSRF
//!    and host guard on a static asset, an API GET and an API mutation.
//! 3. **Response shapes** ([`shapes`]): order, names and JSON types of the fields of every
//!    testable `GET /api/…` response against `tests/snapshots/api_shapes.txt`;
//!    `api_shapes_optional.txt` holds the types of fields that are `null` by default.
//! 4. **Error envelope** ([`errors`]): unknown route, broken JSON on `JsonBody` and on `Json`
//!    endpoints (which still differ).
//! 5. **Embedded assets** ([`assets`]): every shipped file arrives with 200, the right type
//!    and the same bytes as the file in `web/`.
//!
//! **Regenerating the snapshots** (only after an intended change):
//!
//! ```text
//! PIDASH_BLESS=1 cargo test --no-default-features behaviour_snapshots
//! git diff tests/snapshots/      # review the change, then commit
//! ```
//!
//! Without the variable, the tests fail with a line diff.
//!
//! PiDash is a pure binary crate, so integration tests in `tests/` cannot import
//! `build_router` or `AppState`. That is why the tests live in the crate, while the snapshot
//! files are in `tests/snapshots/`, outside `src/`, where the source scan never reads them.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use axum::body::{to_bytes, Body};
use axum::http::{header, HeaderMap, HeaderValue, Method, Request, StatusCode};
use axum::Router;
use tower::ServiceExt;

use crate::test_support::{build_request, TestApp};

// ------------------------------ Shared helpers --------------------------------

/// Directory of the committed snapshot files.
fn snapshot_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/snapshots")
}

/// `PIDASH_BLESS=1`: write the snapshots instead of comparing them.
fn bless() -> bool {
    std::env::var("PIDASH_BLESS").is_ok_and(|v| v == "1")
}

/// Line diff (LCS) from `expected` to `actual`: only the changed lines, with line numbers, so
/// that a failure is readable without a tool.
fn line_diff(expected: &str, actual: &str) -> String {
    let a: Vec<&str> = expected.lines().collect();
    let b: Vec<&str> = actual.lines().collect();
    // lcs[i][j] = length of the longest common subsequence of a[i..] and b[j..].
    let mut lcs = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            lcs[i][j] = if a[i] == b[j] {
                lcs[i + 1][j + 1] + 1
            } else {
                lcs[i + 1][j].max(lcs[i][j + 1])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    let mut out = String::new();
    while i < a.len() || j < b.len() {
        if i < a.len() && j < b.len() && a[i] == b[j] {
            i += 1;
            j += 1;
        } else if j < b.len() && (i == a.len() || lcs[i][j + 1] >= lcs[i + 1][j]) {
            out.push_str(&format!("  + (actual, line {:>3})   {}\n", j + 1, b[j]));
            j += 1;
        } else {
            out.push_str(&format!("  - (snapshot, line {:>3}) {}\n", i + 1, a[i]));
            i += 1;
        }
    }
    out
}

/// Compares `actual` with the snapshot file `name`, or writes it with `PIDASH_BLESS=1`.
fn assert_snapshot(name: &str, actual: &str) {
    let path = snapshot_dir().join(name);
    if bless() {
        std::fs::create_dir_all(snapshot_dir()).expect("create snapshot directory");
        std::fs::write(&path, actual).expect("write snapshot");
        return;
    }
    let expected = std::fs::read_to_string(&path).unwrap_or_else(|e| {
        panic!(
            "cannot read snapshot {} ({e}). Create it with: \
             PIDASH_BLESS=1 cargo test --no-default-features behaviour_snapshots",
            path.display()
        )
    });
    if expected != actual {
        panic!(
            "\nsnapshot {name} differs from the actual behaviour:\n\n{}\n\
             If the change is intended, regenerate the snapshot and review the diff:\n  \
             PIDASH_BLESS=1 cargo test --no-default-features behaviour_snapshots\n",
            line_diff(&expected, actual)
        );
    }
}

/// Raw response. Unlike `test_support::send` it keeps the body as bytes, because
/// `serde_json::Value` sorts object keys and would hide the order of the fields.
struct Raw {
    status: StatusCode,
    headers: HeaderMap,
    body: Vec<u8>,
}

impl Raw {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    fn header(&self, name: impl header::AsHeaderName) -> Option<&str> {
        self.headers.get(name).and_then(|v| v.to_str().ok())
    }
}

async fn raw(app: &Router, req: Request<Body>) -> Raw {
    let resp = app
        .clone()
        .oneshot(req)
        .await
        .expect("the router is infallible");
    let status = resp.status();
    let headers = resp.headers().clone();
    let body = to_bytes(resp.into_body(), 32 * 1024 * 1024)
        .await
        .expect("read body")
        .to_vec();
    Raw {
        status,
        headers,
        body,
    }
}

async fn get(app: &Router, uri: &str) -> Raw {
    raw(app, build_request(Method::GET, uri, None)).await
}

fn with_header(
    mut req: Request<Body>,
    name: header::HeaderName,
    value: &'static str,
) -> Request<Body> {
    req.headers_mut()
        .insert(name, HeaderValue::from_static(value));
    req
}

/// Request with any body (even a broken one) and an optional content type.
fn with_body(
    method: Method,
    uri: &str,
    content_type: Option<&'static str>,
    body: &str,
) -> Request<Body> {
    let mut req = build_request(method, uri, None);
    *req.body_mut() = Body::from(body.to_string());
    if let Some(ct) = content_type {
        req.headers_mut()
            .insert(header::CONTENT_TYPE, HeaderValue::from_static(ct));
    }
    req
}

// ------------------------------ 1. Route table --------------------------------

pub(crate) mod routes {
    use super::*;

    /// File in `tests/snapshots/`: one sorted `METHOD /path` per line. `SERVICE /path` is a
    /// directory mounted with `nest_service`.
    const SNAPSHOT: &str = "routes.txt";

    /// Method router constructors of axum as they appear in the source.
    const METHODS: &[&str] = &["get", "post", "put", "delete", "patch", "head", "options"];

    /// All `.rs` files in `dir`, recursively, sorted.
    fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
        let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
            .expect("read src/")
            .map(|e| e.expect("read entry").path())
            .collect();
        entries.sort();
        for p in entries {
            if p.is_dir() {
                rust_files(&p, out);
            } else if p.extension().is_some_and(|e| e == "rs") {
                out.push(p);
            }
        }
    }

    /// Names of the modules compiled only for tests (`#[cfg(test)]` directly before
    /// `mod name;`); their files do not count.
    fn test_modules(sources: &[(PathBuf, String)]) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        for (_, text) in sources {
            let lines: Vec<&str> = text.lines().map(str::trim).collect();
            for w in lines.windows(2) {
                if w[0] != "#[cfg(test)]" {
                    continue;
                }
                let decl = w[1]
                    .trim_start_matches("pub(crate) ")
                    .trim_start_matches("pub(super) ")
                    .trim_start_matches("pub ");
                if let Some(name) = decl.strip_prefix("mod ").and_then(|r| r.strip_suffix(';')) {
                    out.insert(name.trim().to_string());
                }
            }
        }
        out
    }

    /// Production part of a file: without comment lines and without the final
    /// `#[cfg(test)] mod … { … }`, whose test routers are not routes of the service.
    fn production(text: &str) -> String {
        let lines: Vec<&str> = text.lines().collect();
        let mut out = String::new();
        for (i, line) in lines.iter().enumerate() {
            let next = lines.get(i + 1).copied().unwrap_or("");
            if *line == "#[cfg(test)]" && next.starts_with("mod ") && next.ends_with('{') {
                break;
            }
            if line.trim_start().starts_with("//") {
                continue;
            }
            out.push_str(line);
            out.push('\n');
        }
        out
    }

    /// Reads the first string literal from `rest` (directly after `.route(` or
    /// `.nest_service(`) and returns it with the text behind it.
    fn path_literal(rest: &str) -> Option<(&str, &str)> {
        let rest = rest.trim_start().strip_prefix('"')?;
        let end = rest.find('"')?;
        Some((&rest[..end], &rest[end + 1..]))
    }

    /// Methods of a method router expression (`get(a).post(b)`): the identifiers directly
    /// before a `(` at depth 0, up to the closing parenthesis of the `.route(` call. Unknown
    /// expressions (such as `any(…)` or `on(…)`) fail loudly instead of being miscounted.
    fn methods(expr: &str, at: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut depth = 0usize;
        let mut ident = String::new();
        for c in expr.chars() {
            match c {
                '(' => {
                    if depth == 0 {
                        assert!(
                            METHODS.contains(&ident.as_str()),
                            "{at}: the route scan does not know the method router expression \
                             `{ident}(…)`; extend the scan (behaviour_snapshots.rs)"
                        );
                        out.push(ident.to_uppercase());
                    }
                    depth += 1;
                    ident.clear();
                }
                ')' => {
                    if depth == 0 {
                        return out;
                    }
                    depth -= 1;
                    ident.clear();
                }
                c if c.is_alphanumeric() || c == '_' => ident.push(c),
                _ => ident.clear(),
            }
        }
        panic!("{at}: `.route(` without a closing parenthesis");
    }

    /// All routes from the production source in `src/` as sorted `METHOD /path` lines.
    pub(crate) fn source_routes() -> BTreeSet<String> {
        routes_below("")
    }

    /// Like [`source_routes`], only from the files below `dir` of `src/`.
    pub(crate) fn routes_below(dir: &str) -> BTreeSet<String> {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        rust_files(&src, &mut files);
        let sources: Vec<(PathBuf, String)> = files
            .into_iter()
            .map(|p| {
                let t = std::fs::read_to_string(&p).expect("read source file");
                (p, t)
            })
            .collect();
        let test_only = test_modules(&sources);
        let mut out = BTreeSet::new();
        for (path, text) in &sources {
            // Skip `foo.rs` and `foo/…` of a `#[cfg(test)] mod foo;`.
            let rel = path.strip_prefix(&src).expect("in src/");
            let is_test = rel.components().any(|c| {
                let s = c.as_os_str().to_string_lossy();
                test_only.contains(s.trim_end_matches(".rs"))
            });
            if is_test || !rel.starts_with(dir) {
                continue;
            }
            let prod = production(text);
            let at = rel.display().to_string();
            // Registrations whose effective path the scan cannot know: fail loudly instead of
            // missing a route.
            for unknown in [
                ".nest(",
                ".route_service(",
                ".fallback(",
                ".fallback_service(",
            ] {
                assert!(
                    !prod.contains(unknown),
                    "{at}: the route scan does not know `{unknown}…)`; extend the scan \
                     (behaviour_snapshots.rs)"
                );
            }
            for (i, _) in prod.match_indices(".route(") {
                let rest = &prod[i + ".route(".len()..];
                let (p, after) = path_literal(rest).unwrap_or_else(|| {
                    panic!("{at}: `.route(` without a path literal, which the scan needs")
                });
                let ms = methods(after, &at);
                assert!(!ms.is_empty(), "{at}: route {p} without a method");
                for m in ms {
                    assert!(
                        out.insert(format!("{m} {p}")),
                        "{at}: route {m} {p} is registered twice"
                    );
                }
            }
            for (i, _) in prod.match_indices(".nest_service(") {
                let rest = &prod[i + ".nest_service(".len()..];
                let (p, _) = path_literal(rest)
                    .unwrap_or_else(|| panic!("{at}: `.nest_service(` without a path literal"));
                out.insert(format!("SERVICE {p}"));
            }
        }
        out
    }

    /// Who may call each route of a plugin, as [`crate::login`] decides it. A new route gets a
    /// line here, and with it a look at whether screens and API keys should reach it.
    #[test]
    fn every_plugin_route_is_classified() {
        let mut table = String::new();
        for route in routes_below("plugins") {
            let (method, pattern) = route.split_once(' ').expect("METHOD /path");
            assert_ne!(method, "SERVICE", "{route}: a plugin serves no directory");
            let who = crate::login::who_may(&method.parse().unwrap(), &concrete(pattern));
            // Open only where the core's list names the address: the return from Google, where
            // the flow that was begun counts.
            let open = route == "GET /login/google/callback";
            assert_eq!(who == "everyone", open, "{route}: {who}");
            table.push_str(&format!("{route}: {who}\n"));
        }
        assert!(table.lines().count() > 30, "the scan found too few routes");
        super::assert_snapshot("plugin_access.txt", &table);
    }

    fn as_text(routes: &BTreeSet<String>) -> String {
        let mut s = String::new();
        for r in routes {
            s.push_str(r);
            s.push('\n');
        }
        s
    }

    /// The routes of the committed snapshot. When blessing, those of the scan, so that the
    /// tests do not depend on the order of writing.
    pub(crate) fn snapshot_routes() -> BTreeSet<String> {
        if bless() {
            return source_routes();
        }
        std::fs::read_to_string(snapshot_dir().join(SNAPSHOT))
            .expect("read tests/snapshots/routes.txt")
            .lines()
            .map(str::to_string)
            .collect()
    }

    /// Path pattern to concrete path (`{id}`/`{*path}` -> `zz9`).
    pub(crate) fn concrete(pattern: &str) -> String {
        pattern
            .split('/')
            .map(|seg| {
                if seg.starts_with('{') && seg.ends_with('}') {
                    "zz9"
                } else {
                    seg
                }
            })
            .collect::<Vec<_>>()
            .join("/")
    }

    /// Asks the real router with a method no route knows. For a known path axum answers `405`
    /// with an `Allow` header (the registered methods), for an unknown one `404`, and no
    /// handler ever runs.
    pub(crate) async fn probe(app: &Router, path: &str) -> (StatusCode, BTreeSet<String>) {
        let method = Method::from_bytes(b"PROBE").expect("valid method name");
        let r = raw(app, build_request(method, path, None)).await;
        let allowed = r
            .header(header::ALLOW)
            .map(|v| {
                v.split(',')
                    .map(|m| m.trim().to_string())
                    .filter(|m| !m.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        (r.status, allowed)
    }

    /// The source registers exactly the routes of the snapshot. Fails for every added,
    /// removed or renamed route.
    #[test]
    fn source_registers_exactly_the_routes_of_the_snapshot() {
        let routes = source_routes();
        assert!(
            routes.len() > 50,
            "the scan finds only {} routes; is it broken?",
            routes.len()
        );
        assert_snapshot(SNAPSHOT, &as_text(&routes));
    }

    /// Every route of the snapshot exists in the real router with exactly these methods. This
    /// catches what the scan cannot see (a route from a macro, a wrongly merged sub-router, a
    /// missing `.merge(…)`).
    #[tokio::test]
    async fn real_router_knows_exactly_the_methods_of_the_snapshot() {
        let app = TestApp::new();
        let mut by_path: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut services = Vec::new();
        for line in snapshot_routes() {
            let (m, p) = line
                .split_once(' ')
                .unwrap_or_else(|| panic!("snapshot line without a space: {line:?}"));
            if m == "SERVICE" {
                services.push(p.to_string());
            } else {
                by_path
                    .entry(p.to_string())
                    .or_default()
                    .insert(m.to_string());
            }
        }
        for (path, mut methods) in by_path {
            // axum answers HEAD with the GET handler and names it in `Allow`.
            if methods.contains("GET") {
                methods.insert("HEAD".to_string());
            }
            let (status, allowed) = probe(&app.router, &concrete(&path)).await;
            assert_eq!(
                status,
                StatusCode::METHOD_NOT_ALLOWED,
                "route {path} is missing in the real router (404 = unknown path)"
            );
            assert_eq!(allowed, methods, "methods of route {path}");
        }
        // Directory services (`ServeDir`): known = 405 with GET/HEAD.
        for path in services {
            let (status, allowed) = probe(&app.router, &format!("{path}/zz9")).await;
            assert_eq!(
                status,
                StatusCode::METHOD_NOT_ALLOWED,
                "service {path} is missing"
            );
            let want: BTreeSet<String> = ["GET", "HEAD"].map(String::from).into();
            assert_eq!(allowed, want, "methods of service {path}");
        }
    }

    /// Cross-check: the probe really tells an unknown path (404) from a known one (405).
    #[tokio::test]
    async fn probe_reports_unknown_paths_as_404() {
        let app = TestApp::new();
        for path in [
            "/api/v1/does-not-exist",
            "/api/today/zz9",
            "/does-not-exist",
            "/api/v1/playlists/zz9/does-not-exist",
        ] {
            let (status, allowed) = probe(&app.router, path).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
            assert!(allowed.is_empty(), "{path}: {allowed:?}");
        }
    }

    /// The scan itself: comments, test modules and nested parentheses.
    #[test]
    fn scan_finds_methods_and_ignores_tests_and_comments() {
        assert_eq!(
            methods("\n get(a).post(b),\n)\n.route(", "t"),
            vec!["GET", "POST"]
        );
        assert_eq!(
            methods(", axum::routing::delete(h(x(1))))", "t"),
            vec!["DELETE"]
        );
        let text =
            "fn r() {\n    // .route(\"/comment\", get(x))\n    a.route(\"/real\", get(x));\n}\n\
                    #[cfg(test)]\nmod tests {\n    fn t() { a.route(\"/test\", get(x)); }\n}\n";
        let p = production(text);
        assert!(p.contains("/real") && !p.contains("/comment") && !p.contains("/test"));
        assert_eq!(concrete("/a/{id}/b/{*rest}"), "/a/zz9/b/zz9");
    }
}

// ------------------------------ 2. Middleware order ---------------------------

/// `router.rs`, `test_support` and `api/mod.rs` cover the basics (compression per type, CSRF
/// matrix, ETag). Checked here: all security headers on every kind of response, the order of
/// the guards (host before CSRF before routing and handler), cache headers of API and
/// `ServeDir` responses, compression threshold and preference, and SSE on the real router.
mod middleware {
    use super::*;
    use crate::audio::AudioCmd;
    use serde_json::json;

    /// One representative asset, one API GET, one API mutation.
    const ASSET: &str = "/settings/settings.css";
    const API_GET: &str = "/api/settings";
    const API_MUTATION: &str = "/api/v1/audio/normalize";

    fn mutation() -> Request<Body> {
        build_request(Method::POST, API_MUTATION, Some(json!({"enabled": true})))
    }

    fn foreign_origin(req: Request<Body>) -> Request<Body> {
        with_header(req, header::ORIGIN, "https://evil.example")
    }

    fn foreign_host(req: Request<Body>) -> Request<Body> {
        with_header(req, header::HOST, "rebinding.example")
    }

    /// `security_headers` is the outermost response layer: all three headers are on every
    /// response, including those of the inner guards and the fallback.
    fn assert_security_headers(r: &Raw, at: &str) {
        assert_eq!(r.header(header::X_FRAME_OPTIONS), Some("DENY"), "{at}");
        assert_eq!(
            r.header(header::X_CONTENT_TYPE_OPTIONS),
            Some("nosniff"),
            "{at}"
        );
        assert_eq!(
            r.header(header::REFERRER_POLICY),
            Some("no-referrer"),
            "{at}"
        );
    }

    #[tokio::test]
    async fn security_headers_are_on_every_kind_of_response() {
        let app = TestApp::new();
        let probe = Method::from_bytes(b"PROBE").unwrap();
        let cases: Vec<(&str, Request<Body>, StatusCode)> = vec![
            (
                "asset 200",
                build_request(Method::GET, ASSET, None),
                StatusCode::OK,
            ),
            (
                "asset 304",
                with_header(
                    build_request(Method::GET, ASSET, None),
                    header::IF_NONE_MATCH,
                    "*",
                ),
                StatusCode::NOT_MODIFIED,
            ),
            (
                "redirect 307",
                build_request(Method::GET, "/house", None),
                StatusCode::TEMPORARY_REDIRECT,
            ),
            (
                "API GET 200",
                build_request(Method::GET, API_GET, None),
                StatusCode::OK,
            ),
            ("API mutation 200", mutation(), StatusCode::OK),
            (
                "handler error 400",
                with_body(Method::POST, API_MUTATION, Some("application/json"), "{"),
                StatusCode::BAD_REQUEST,
            ),
            (
                "fallback 404",
                build_request(Method::GET, "/api/v1/does-not-exist", None),
                StatusCode::NOT_FOUND,
            ),
            (
                "method 405",
                build_request(probe, API_GET, None),
                StatusCode::METHOD_NOT_ALLOWED,
            ),
            (
                "CSRF 403",
                foreign_origin(mutation()),
                StatusCode::FORBIDDEN,
            ),
            (
                "host 421",
                foreign_host(build_request(Method::GET, API_GET, None)),
                StatusCode::MISDIRECTED_REQUEST,
            ),
        ];
        for (at, req, status) in cases {
            let r = raw(&app.router, req).await;
            assert_eq!(r.status, status, "{at}: {}", r.text());
            assert_security_headers(&r, at);
        }
    }

    #[tokio::test]
    async fn cache_headers_per_kind_of_response() {
        let app = TestApp::new();

        // Embedded asset: `no-cache` and a weak ETag (from `serve_asset`).
        let r = get(&app.router, ASSET).await;
        assert_eq!(r.status, StatusCode::OK);
        assert_eq!(r.header(header::CACHE_CONTROL), Some("no-cache"));
        assert!(r
            .header(header::ETAG)
            .is_some_and(|e| e.starts_with("W/\"")));

        // API responses belong to the signed-in user: no cache may keep them.
        for (at, req) in [
            ("API GET", build_request(Method::GET, API_GET, None)),
            ("API mutation", mutation()),
        ] {
            let r = raw(&app.router, req).await;
            assert_eq!(r.status, StatusCode::OK, "{at}");
            assert_eq!(
                r.header(header::CACHE_CONTROL),
                Some("private, no-store"),
                "{at}"
            );
            assert_eq!(r.header(header::ETAG), None, "{at}");
            assert_eq!(
                r.header(header::CONTENT_TYPE),
                Some("application/json"),
                "{at}"
            );
        }

        // `ServeDir` for /fonts sends no cache header of its own; the `cache_static` layer adds
        // it: fonts for a week, stylesheets with revalidation (they change with a release).
        for (uri, ct, cc) in [
            ("/fonts/alexandria.css", "text/css", "no-cache"),
            ("/fonts/base.css", "text/css", "no-cache"),
            (
                "/fonts/GoogleSans-Latin.woff2",
                "font/woff2",
                "public, max-age=604800",
            ),
        ] {
            let r = get(&app.router, uri).await;
            assert_eq!(r.status, StatusCode::OK, "{uri}");
            assert_eq!(r.header(header::CACHE_CONTROL), Some(cc), "{uri}");
            assert_eq!(r.header(header::CONTENT_TYPE), Some(ct), "{uri}");
        }
        // Revalidation costs only a 304.
        let etag = get(&app.router, "/fonts/alexandria.css").await;
        let etag = etag.header(header::ETAG).expect("ETag").to_string();
        let mut req = build_request(Method::GET, "/fonts/alexandria.css", None);
        req.headers_mut()
            .insert(header::IF_NONE_MATCH, etag.parse().unwrap());
        let r = raw(&app.router, req).await;
        assert_eq!(r.status, StatusCode::NOT_MODIFIED);
        assert_eq!(r.header(header::CACHE_CONTROL), Some("no-cache"));
        // Error responses are not cached (404, 403 of the CSRF guard).
        let r = get(&app.router, "/fonts/does-not-exist.woff2").await;
        assert_eq!(r.status, StatusCode::NOT_FOUND);
        assert_eq!(r.header(header::CACHE_CONTROL), None);
        let r = raw(
            &app.router,
            foreign_origin(build_request(Method::POST, "/fonts/alexandria.css", None)),
        )
        .await;
        assert_eq!(r.status, StatusCode::FORBIDDEN);
        assert_eq!(r.header(header::CACHE_CONTROL), Some("no-store"));
        let r = raw(
            &app.router,
            foreign_host(build_request(Method::GET, "/fonts/alexandria.css", None)),
        )
        .await;
        assert_eq!(r.status, StatusCode::MISDIRECTED_REQUEST);
        assert_eq!(r.header(header::CACHE_CONTROL), None);
        // Outside /fonts the layer sets nothing.
        let r = get(&app.router, "/media/does-not-exist.mp4").await;
        assert_eq!(r.status, StatusCode::NOT_FOUND);
        assert_eq!(r.header(header::CACHE_CONTROL), Some("private, no-cache"));
    }

    /// Response to `req` with the given `Accept-Encoding`.
    async fn encoded(app: &Router, req: Request<Body>, accept: Option<&'static str>) -> Raw {
        let req = match accept {
            Some(a) => with_header(req, header::ACCEPT_ENCODING, a),
            None => req,
        };
        raw(app, req).await
    }

    #[tokio::test]
    async fn compression_is_negotiated_per_kind_of_response() {
        let app = TestApp::new();
        // (case, request factory, Accept-Encoding, expected Content-Encoding)
        type Factory = fn() -> Request<Body>;
        let asset: Factory = || build_request(Method::GET, ASSET, None);
        let api: Factory = || build_request(Method::GET, API_GET, None);
        let cases: Vec<(&str, Factory, Option<&'static str>, Option<&str>)> = vec![
            ("asset without Accept-Encoding", asset, None, None),
            ("asset gzip", asset, Some("gzip"), Some("gzip")),
            ("asset br", asset, Some("br"), Some("br")),
            // Both offered: Brotli wins (preference of tower-http).
            ("asset gzip+br", asset, Some("gzip, br"), Some("br")),
            // Encodings that are not enabled are ignored.
            ("asset deflate/zstd", asset, Some("deflate, zstd"), None),
            ("API GET without Accept-Encoding", api, None, None),
            ("API GET gzip", api, Some("gzip"), Some("gzip")),
            ("API GET br", api, Some("br"), Some("br")),
            // Below 32 bytes the response stays uncompressed (`DefaultPredicate`).
            (
                "API GET tiny (/api/time)",
                || build_request(Method::GET, "/api/time", None),
                Some("gzip, br"),
                None,
            ),
            // Mutation response `{"enabled":true}` (16 bytes): uncompressed too.
            ("API mutation tiny", mutation, Some("gzip, br"), None),
            // The error envelope of a mutation (>= 32 bytes) is compressed.
            (
                "API mutation error envelope",
                || with_body(Method::POST, API_MUTATION, Some("application/json"), "{"),
                Some("gzip"),
                Some("gzip"),
            ),
            // SVG is text and gets compressed, PNG/JPEG do not.
            (
                "SVG",
                || build_request(Method::GET, "/icons/favicon.svg", None),
                Some("gzip"),
                Some("gzip"),
            ),
            (
                "JPEG",
                || build_request(Method::GET, "/bg/bg-dark.jpg", None),
                Some("gzip, br"),
                None,
            ),
        ];
        for (at, factory, accept, want) in cases {
            let r = encoded(&app.router, factory(), accept).await;
            assert!(
                r.status.is_success() || r.status == StatusCode::BAD_REQUEST,
                "{at}: {}",
                r.status
            );
            assert_eq!(r.header(header::CONTENT_ENCODING), want, "{at}");
            if want.is_some() {
                assert!(
                    r.header(header::VARY)
                        .is_some_and(|v| v.to_ascii_lowercase().contains("accept-encoding")),
                    "{at}: Vary is missing"
                );
                // The compressed body is really not plain text any more.
                assert!(serde_json::from_slice::<serde_json::Value>(&r.body).is_err());
            }
        }
    }

    /// SSE on the real router is never compressed (events would arrive in batches). Only the
    /// response head is read, since the stream never ends.
    #[tokio::test]
    async fn sse_route_is_never_compressed_on_the_real_router() {
        let app = TestApp::new();
        let req = with_header(
            build_request(Method::GET, "/api/v1/audio/events", None),
            header::ACCEPT_ENCODING,
            "gzip, br",
        );
        let resp = app.router.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            resp.headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("text/event-stream")
        );
        assert!(!resp.headers().contains_key(header::CONTENT_ENCODING));
        assert_eq!(
            resp.headers()
                .get(header::X_FRAME_OPTIONS)
                .and_then(|v| v.to_str().ok()),
            Some("DENY")
        );
    }

    /// The CSRF guard comes before routing and handler. A cross-origin request ends in 403 and
    /// the handler does not run; requests without an Origin pass.
    #[tokio::test]
    async fn csrf_guard_rejects_cross_origin_mutation_before_the_handler() {
        let mut app = TestApp::new();

        let r = raw(
            &app.router,
            foreign_origin(build_request(Method::POST, "/api/stop", None)),
        )
        .await;
        assert_eq!(r.status, StatusCode::FORBIDDEN);
        assert!(r.text().contains("cross-origin request denied"));
        assert_eq!(r.header(header::CONTENT_TYPE), Some("application/json"));
        assert!(
            app.audio_rx.try_recv().is_err(),
            "the handler ran despite 403 (the engine got a command)"
        );

        // Without Origin (Stream Deck, curl) the same request reaches the handler.
        let r = raw(&app.router, build_request(Method::POST, "/api/stop", None)).await;
        assert_eq!(r.status, StatusCode::OK);
        assert!(matches!(app.audio_rx.try_recv(), Ok(AudioCmd::Stop)));

        // The guard also wraps the fallback: unknown route -> 403, not 404.
        let r = raw(
            &app.router,
            foreign_origin(build_request(Method::POST, "/api/v1/does-not-exist", None)),
        )
        .await;
        assert_eq!(r.status, StatusCode::FORBIDDEN);

        // The same goes for reading; only what is open without a login stays open.
        for (uri, want) in [(ASSET, StatusCode::OK), (API_GET, StatusCode::FORBIDDEN)] {
            let r = raw(
                &app.router,
                foreign_origin(build_request(Method::GET, uri, None)),
            )
            .await;
            assert_eq!(r.status, want, "{uri}");
        }
    }

    /// The host guard is outside CSRF, routing and handler. A foreign `Host` ends in 421 (plain
    /// text) for every kind of response.
    #[tokio::test]
    async fn host_guard_rejects_a_foreign_host_before_anything_else() {
        let mut app = TestApp::new();
        let cases: Vec<(&str, Request<Body>)> = vec![
            ("asset", build_request(Method::GET, ASSET, None)),
            ("API GET", build_request(Method::GET, API_GET, None)),
            ("API mutation", mutation()),
            (
                "mutation with an engine command",
                build_request(Method::POST, "/api/stop", None),
            ),
            // Foreign host and foreign origin: the host guard answers first.
            ("foreign host + origin", foreign_origin(mutation())),
            // The fallback is behind the guard too: 421, not 404.
            (
                "unknown route",
                build_request(Method::GET, "/api/v1/does-not-exist", None),
            ),
        ];
        for (at, req) in cases {
            let r = raw(&app.router, foreign_host(req)).await;
            assert_eq!(r.status, StatusCode::MISDIRECTED_REQUEST, "{at}");
            assert_eq!(r.text(), "unknown host", "{at}");
            assert_eq!(
                r.header(header::CONTENT_TYPE),
                Some("text/plain; charset=utf-8"),
                "{at}"
            );
            assert_security_headers(&r, at);
        }
        assert!(
            app.audio_rx.try_recv().is_err(),
            "the handler ran despite 421 (the engine got a command)"
        );
        // No Host header at all: 421 as well.
        let mut req = build_request(Method::GET, API_GET, None);
        req.headers_mut().remove(header::HOST);
        assert_eq!(
            raw(&app.router, req).await.status,
            StatusCode::MISDIRECTED_REQUEST
        );
    }

    /// Whatever arrives through a Cloudflare tunnel fails on the real router on every path,
    /// even those open without a login; only the host guard comes before it.
    #[tokio::test]
    async fn cloudflare_is_rejected_after_the_host_guard() {
        let app = TestApp::new();
        let marker = header::HeaderName::from_static("cf-ray");
        let tunnel = |req| with_header(req, marker.clone(), "1");
        for (at, req) in [
            ("asset", build_request(Method::GET, ASSET, None)),
            ("API GET", build_request(Method::GET, API_GET, None)),
            ("API mutation", mutation()),
            ("foreign origin", foreign_origin(mutation())),
            ("media", build_request(Method::GET, "/media/a.mp4", None)),
        ] {
            let r = raw(&app.router, tunnel(req)).await;
            assert_eq!(r.status, StatusCode::FORBIDDEN, "{at}");
            assert_security_headers(&r, at);
        }
        let get = build_request(Method::GET, API_GET, None);
        let r = raw(&app.router, tunnel(with_header(get, header::HOST, "x"))).await;
        assert_eq!(r.status, StatusCode::MISDIRECTED_REQUEST);
    }
}

// ------------------------------ 3. Response shapes ----------------------------

mod shapes {
    use super::*;
    use serde::de::{Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
    use serde_json::json;

    const SNAPSHOT: &str = "api_shapes.txt";

    /// Shape of a JSON value: only keys (in document order) and types, no values. Uses its own
    /// deserializer visitor because `serde_json::Value` keeps objects as a sorted map.
    #[derive(Debug, Clone, PartialEq)]
    enum Shape {
        Null,
        Bool,
        Number,
        String,
        Array(Vec<Shape>),
        Object(Vec<(String, Shape)>),
        /// `Option` field that is `null` or a value of this type, depending on the host.
        Optional(&'static str),
    }

    struct ShapeVisitor;

    impl<'de> Visitor<'de> for ShapeVisitor {
        type Value = Shape;

        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("any JSON")
        }
        fn visit_bool<E>(self, _: bool) -> Result<Shape, E> {
            Ok(Shape::Bool)
        }
        fn visit_i64<E>(self, _: i64) -> Result<Shape, E> {
            Ok(Shape::Number)
        }
        fn visit_u64<E>(self, _: u64) -> Result<Shape, E> {
            Ok(Shape::Number)
        }
        fn visit_f64<E>(self, _: f64) -> Result<Shape, E> {
            Ok(Shape::Number)
        }
        fn visit_str<E>(self, _: &str) -> Result<Shape, E> {
            Ok(Shape::String)
        }
        fn visit_unit<E>(self) -> Result<Shape, E> {
            Ok(Shape::Null)
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Shape, A::Error> {
            let mut v = Vec::new();
            while let Some(f) = seq.next_element::<Shape>()? {
                v.push(f);
            }
            Ok(Shape::Array(v))
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Shape, A::Error> {
            let mut v = Vec::new();
            while let Some((k, f)) = map.next_entry::<String, Shape>()? {
                v.push((k, f));
            }
            Ok(Shape::Object(v))
        }
    }

    impl<'de> Deserialize<'de> for Shape {
        fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Shape, D::Error> {
            d.deserialize_any(ShapeVisitor)
        }
    }

    impl Shape {
        /// The distinct element shapes of an array, in order of first appearance.
        fn element_shapes(elements: &[Shape]) -> Vec<&Shape> {
            let mut out: Vec<&Shape> = Vec::new();
            for e in elements {
                if !out.contains(&e) {
                    out.push(e);
                }
            }
            out
        }

        /// Type on one line.
        fn kind(&self) -> String {
            match self {
                Shape::Null => "null".into(),
                Shape::Bool => "bool".into(),
                Shape::Number => "number".into(),
                Shape::String => "string".into(),
                Shape::Optional(kind) => format!("null or {kind} (depends on the host)"),
                Shape::Object(_) => "object".into(),
                Shape::Array(e) => {
                    let shapes = Self::element_shapes(e);
                    match shapes.as_slice() {
                        [] => "array (empty)".into(),
                        [one] => format!("array of {}", one.kind()),
                        many => format!("array of {} Formen", many.len()),
                    }
                }
            }
        }

        /// Writes the fields below, indented by two spaces per level.
        fn children(&self, indent: usize, out: &mut String) {
            let pad = " ".repeat(indent);
            match self {
                Shape::Object(fields) => {
                    for (k, f) in fields {
                        out.push_str(&format!("{pad}{k}: {}\n", f.kind()));
                        f.children(indent + 2, out);
                    }
                }
                Shape::Array(e) => {
                    let shapes = Self::element_shapes(e);
                    if let [one] = shapes.as_slice() {
                        one.children(indent, out);
                    } else {
                        for (i, f) in shapes.iter().enumerate() {
                            out.push_str(&format!("{pad}| Form {}: {}\n", i + 1, f.kind()));
                            f.children(indent + 2, out);
                        }
                    }
                }
                _ => {}
            }
        }

        /// Replaces the given top-level `(field, type)` pairs with [`Shape::Optional`], but
        /// only if the value is `null` or really has this type; any other type stays and
        /// breaks the snapshot.
        fn with_optional(self, fields: &[(&str, &'static str)]) -> Shape {
            let Shape::Object(f) = self else { return self };
            // `<field>_i18n` accompanies a translated text and is absent when the text is.
            let companion = |k: &str| {
                k.strip_suffix("_i18n")
                    .is_some_and(|text| fields.iter().any(|(name, _)| *name == text))
            };
            Shape::Object(
                f.into_iter()
                    .filter(|(k, _)| !companion(k))
                    .map(|(k, v)| {
                        let want = fields.iter().find(|(name, _)| *name == k);
                        match want {
                            Some((_, kind)) if v == Shape::Null || v.kind() == *kind => {
                                (k, Shape::Optional(kind))
                            }
                            _ => (k, v),
                        }
                    })
                    .collect(),
            )
        }
    }

    /// A pinned GET endpoint.
    struct Endpoint {
        /// Route pattern as in `routes.txt` (for the completeness check).
        route: &'static str,
        /// The concrete request to the prepared test app.
        uri: &'static str,
        /// Top-level fields that are `null` or a value of the given type, depending on the
        /// host.
        optional: &'static [(&'static str, &'static str)],
    }

    const fn ep(route: &'static str) -> Endpoint {
        Endpoint {
            route,
            uri: route,
            optional: &[],
        }
    }

    /// All GET endpoints with a pinned response shape.
    const ENDPOINTS: &[Endpoint] = &[
        ep("/api/appointments"),
        ep("/api/audio"),
        ep("/api/settings"),
        ep("/api/time"),
        ep("/api/today"),
        ep("/api/v1/ambient"),
        ep("/api/v1/appearance"),
        ep("/api/v1/audio/normalize"),
        ep("/api/v1/audio/nowplaying"),
        ep("/api/v1/audio/queue"),
        ep("/api/v1/audio/recent"),
        // The timer (`player::SLEEP`) is process-wide and not part of `AppState`: a parallel
        // test that sets it must not interfere here.
        Endpoint {
            route: "/api/v1/audio/sleep",
            uri: "/api/v1/audio/sleep",
            optional: &[("remaining_secs", "number")],
        },
        ep("/api/v1/automations/desk/status"),
        ep("/api/v1/automations/desk/trigger"),
        ep("/api/v1/backup"),
        ep("/api/v1/climate"),
        ep("/api/v1/climate/walls"),
        ep("/api/v1/displays"),
        ep("/api/v1/displays/alerts"),
        ep("/api/v1/downloads"),
        ep("/api/v1/events"),
        ep("/api/v1/favorites"),
        ep("/api/v1/library"),
        ep("/api/v1/livetv"),
        ep("/api/v1/livetv/stations"),
        ep("/api/v1/login"),
        ep("/api/v1/start"),
        ep("/api/v1/start/methods"),
        ep("/api/v1/login/clients"),
        ep("/api/v1/login/screen"),
        ep("/api/v1/login/screens"),
        ep("/api/v1/playlists"),
        Endpoint {
            route: "/api/v1/playlists/{id}/tracks",
            uri: "/api/v1/playlists/p/tracks",
            optional: &[],
        },
        ep("/api/v1/plugins"),
        ep("/api/v1/problems"),
        ep("/api/v1/radio"),
        // `media_disk` is `null` or an object, depending on whether the media directory can be
        // measured (see the extra check in the test).
        Endpoint {
            route: "/api/v1/status",
            uri: "/api/v1/status",
            optional: &[("media_disk", "object")],
        },
        ep("/api/v1/speakers"),
        ep("/api/v1/sunrise"),
        ep("/api/v1/sunrise/channels"),
        // `Option` fields from /proc, file system, ip, rpm: `null` or a value per host.
        Endpoint {
            route: "/api/v1/system",
            uri: "/api/v1/system",
            optional: &[
                ("cores", "number"),
                ("cpu_model", "string"),
                ("cpu_percent", "number"),
                ("deployed_at", "number"),
                ("disk_percent", "number"),
                ("disk_total_gb", "number"),
                ("disk_used_gb", "number"),
                ("hostname", "string"),
                ("kernel", "string"),
                ("mem_percent", "number"),
                ("mem_total_mb", "number"),
                ("mem_used_mb", "number"),
                ("os", "string"),
                ("temp_celsius", "number"),
                ("uptime_s", "number"),
            ],
        },
        // `blocked` depends on the time of day (prayer near).
        Endpoint {
            route: "/api/v1/update",
            uri: "/api/v1/update",
            optional: &[("blocked", "string")],
        },
        // Without weather data (as here): the fallback `{ok:false}`. With data the response is
        // a `serde_json::Value` passed through from `build_weather` (no DTO, keys
        // always in alphabetical order).
        ep("/api/weather"),
        ep("/healthz"),
    ];

    /// GET routes in `/api/` that are deliberately not pinned, with the reason. Every GET route
    /// must be listed here or in [`ENDPOINTS`].
    const EXCLUDED: &[(&str, &str)] = &[
        (
            "/api/v1/sunrise/programme",
            "fetches the program from Sunrise; shape checked in sunrise::guide",
        ),
        (
            "/api/v1/audio/events",
            "SSE stream (text/event-stream), never ends and is not a JSON document",
        ),
        (
            "/api/v1/audio/sync",
            "asks the snapserver over TCP (snapctl::clients_status); 503 without it",
        ),
        (
            "/api/v1/backup/download",
            "returns a file (SQLite), not JSON",
        ),
        (
            "/api/v1/library/export",
            "text file; checked in api::library",
        ),
        (
            "/api/v1/backup/safety-copy",
            "returns a file (SQLite), not JSON",
        ),
        (
            "/api/v1/profile",
            "needs an owner; shape checked in login::tests",
        ),
        (
            "/api/v1/login/setup-code",
            "only before the first account; checked in login::tests",
        ),
        (
            "/api/v1/profile/connections",
            "needs an owner; shape checked in plugins::calendar::microsoft::tests",
        ),
        (
            "/api/v1/profile/outlook",
            "needs an owner; shape checked in plugins::calendar::microsoft::tests",
        ),
        (
            "/api/v1/volume",
            "asks the snapserver over TCP (snapctl::bt_get); 503 without it",
        ),
        (
            "/api/v1/lights",
            "passes on the answer of dirigera-daemon (Unix socket) unchanged",
        ),
        (
            "/api/v1/lights/devices",
            "passes on the answer of dirigera-daemon (Unix socket) unchanged",
        ),
        (
            "/api/v1/motion",
            "passes on the answer of dirigera-daemon (Unix socket) unchanged",
        ),
        (
            "/api/v1/devices",
            "asks the lights service; shape checked in api::devices",
        ),
        (
            "/api/v1/devices/pairing",
            "passes on the answer of the lights service (Unix socket) unchanged",
        ),
        (
            "/api/v1/start/sound",
            "asks the snapserver; assessment checked in problems",
        ),
        (
            "/api/v1/start/times",
            "depends on place and date; shape checked in api::start",
        ),
        ("/api/v1/start/locate", "asks the redirect page (network)"),
        (
            "/api/v1/geocode",
            "asks Open-Meteo (network); 503 without a network",
        ),
        (
            "/api/v1/youtube/search",
            "starts yt-dlp (external process, network)",
        ),
    ];

    /// Reserved port nobody listens on: bound without `listen`, so the kernel refuses
    /// connections at once. The socket must live as long as the port is needed; a parallel test
    /// could take over a port that was merely released.
    fn silent_port() -> (tokio::net::TcpSocket, u16) {
        let s = tokio::net::TcpSocket::new_v4().expect("socket");
        s.bind("127.0.0.1:0".parse().expect("address"))
            .expect("bind port");
        let port = s.local_addr().expect("read address").port();
        (s, port)
    }

    /// Test app with at least one record per list endpoint, so that the element DTOs (track,
    /// event, appointment, …) are pinned too. All values are fixed; nothing depends on the time
    /// of day or on order. `display_port`: see [`silent_port`].
    async fn prepared_app(display_port: u16) -> TestApp {
        use crate::db;
        let mut app = TestApp::new();
        // Sunrise TV: one channel with a running program, so nothing goes to the network.
        let sunrise = crate::plugins::sunrise_of(&app.state).sunrise;
        let guide = &sunrise.guide;
        let channels = serde_json::from_str(r#"[{"id":"SV1","name":"One","number":1}]"#).unwrap();
        guide.set_channels(&app.state.db, channels).unwrap();
        let now = chrono::Utc::now().timestamp();
        for t in [now, now + 60] {
            guide.put(t, &format!(r#"{{"entries":[{{"channelId":"SV1","events":[{{"id":"e","title":"T","startTime":{},"endTime":{}}}]}}]}}"#, now - 60, now + 600));
        }
        let d = &app.state.db;
        db::try_insert_playlist(d, "p", "P", "").unwrap();
        db::try_upsert_track(d, "p", "abc", Some("A"), "abc.mp3", 1, Some(9)).unwrap();
        db::try_set_track_favorite(d, "p", "abc", true).unwrap();
        db::try_history_add(d, "abc", "p", 1_700_000_000).unwrap();
        db::try_livetv_insert(d, "tv1", "https://www.youtube.com/watch?v=abc", "TV", true).unwrap();
        db::log_event(d, "routine", "desk", "up", Some("x"), Some("ok"), "ingest");

        let start = chrono::DateTime::from_timestamp(4_000_000_000, 0).unwrap();
        let calendar = crate::plugins::calendar_of(&app.state).calendar;
        calendar.now.write().loaded(vec![crate::plugins::Ev {
            start,
            end: start + chrono::TimeDelta::hours(1),
            summary: "Appointment".into(),
            all_day: false,
            uid: String::new(),
        }]);
        // Far in the future: counts as current at any time of day, so /api/audio always has
        // at least one event.
        *app.state.test_event.write() = Some(crate::announce::Announcement {
            epoch: i64::MAX / 4,
            file: "adhan.mp3",
            label: "Test".into(),
            then: None,
        });
        app.state
            .infra
            .downloads
            .update(crate::dl_progress::TrackProgress::failed("abc", "broken"));
        {
            let mut np = app.state.now_playing.write();
            np.source = "p".into();
            np.file = "abc.mp3".into();
            np.upcoming = vec![crate::audio::UpNext {
                file: "abc.mp3".into(),
                queued: true,
            }];
        }
        // Only `pidash key add` creates keys; the guard reads them when it is built.
        let key = json!({"id": 1, "kind": "key", "name": "Stream Deck", "hash": "",
                         "created": 1, "last_used": 1});
        let stored = json!({"enabled": false, "last_id": 1, "clients": [key]});
        db::try_kv_set(d, "pairing", &stored.to_string()).unwrap();
        app.router = crate::test_support::owner_router(&app.state);
        // A display on a closed port: `status` stays `null` and `error` is set (no device, no
        // network beyond localhost).
        let r = raw(
            &app.router,
            build_request(
                Method::PUT,
                "/api/v1/displays",
                Some(json!([{"id": "d1", "name": "D1", "host": "127.0.0.1",
                             "port": display_port}])),
            ),
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text());
        crate::plugins::displays_of(&app.state)
            .displays
            .set_alert("d1", "off-after-recovery");
        let sensor = r#"[{"id":"a","room":"R","sensor":"climate","temp_c":21.5,"humidity":45}]"#;
        let wall = "10.0.0.1".parse().unwrap();
        crate::plugins::ikea_prepare(&app.state, sensor, wall, "R");
        *app.state.infra.problems.write() = vec![crate::problems::Problem {
            id: "clock",
            level: crate::problems::Level::Warn,
            text: "Text".into(),
            hint: Some("Hint"),
        }];
        app
    }

    /// Fetches `uri` (must be 200 and JSON) and reads the shape of the response.
    async fn fetch_shape(app: &Router, uri: &str) -> Shape {
        let r = get(app, uri).await;
        assert_eq!(r.status, StatusCode::OK, "{uri}: {}", r.text());
        assert_eq!(
            r.header(header::CONTENT_TYPE),
            Some("application/json"),
            "{uri}"
        );
        serde_json::from_slice(&r.body)
            .unwrap_or_else(|err| panic!("{uri}: not JSON ({err}): {}", r.text()))
    }

    /// One section of the snapshot: heading, type, indented fields, blank line.
    fn section(title: &str, shape: &Shape, text: &mut String) {
        text.push_str(&format!("GET {title} -> 200\n  {}\n", shape.kind()));
        shape.children(4, text);
        text.push('\n');
    }

    /// Field names, field order and JSON types of all endpoints.
    #[tokio::test]
    async fn get_responses_have_the_fields_and_types_of_the_snapshot() {
        let (_reserved, port) = silent_port();
        let app = prepared_app(port).await;
        let mut text = String::new();
        for e in ENDPOINTS {
            let shape = fetch_shape(&app.router, e.uri).await;
            if let Shape::Array(elements) = &shape {
                assert!(
                    !elements.is_empty(),
                    "{}: empty list; the setup provides no element and the DTO would go unchecked",
                    e.uri
                );
            }
            if e.uri == "/api/v1/status" {
                assert_media_disk(&shape);
            }
            section(e.route, &shape.with_optional(e.optional), &mut text);
        }
        assert_snapshot(SNAPSHOT, &text);
    }

    /// The same endpoints in a second state: fields that are `null` above (`Option`) have a
    /// value here, otherwise their type and that of nested DTOs such as `livetv` would go
    /// unchecked.
    #[tokio::test]
    async fn optional_fields_have_the_types_of_the_snapshot() {
        use crate::dl_progress::{Phase, TrackProgress};
        let (_reserved, port) = silent_port();
        let app = prepared_app(port).await;
        let r = &app.router;
        let mut text = String::new();

        crate::db::try_set_status(&app.state.db, "p", "error", Some("broken")).unwrap();
        crate::db::try_update_stats(&app.state.db, "p", 1, 9, 1_700_000_000).unwrap();
        let f = fetch_shape(r, "/api/v1/playlists").await;
        section("/api/v1/playlists [error, synced]", &f, &mut text);

        app.state.infra.downloads.update(TrackProgress {
            bytes: Some(1),
            error: None,
            eta_secs: Some(1),
            percent: Some(50.0),
            phase: Phase::Downloading,
            total_bytes: Some(2),
            yt_id: "abc".into(),
        });
        let f = fetch_shape(r, "/api/v1/downloads").await;
        section("/api/v1/downloads [running]", &f, &mut text);

        // The routine's poll sets the state that `status` shows afterwards.
        fetch_shape(
            r,
            "/api/v1/automations/desk/trigger?next_s=600&state=running&reason=x",
        )
        .await;
        let f = fetch_shape(r, "/api/v1/automations/desk/status").await;
        section(
            "/api/v1/automations/desk/status [Routine aktiv]",
            &f,
            &mut text,
        );

        app.state.infra.engine_beat.beat();
        let f = fetch_shape(r, "/healthz").await;
        section("/healthz [Engine aktiv]", &f, &mut text);

        {
            let mut np = app.state.now_playing.write();
            np.source = "radio:srf1".into();
            np.stream_title_for = "radio:srf1".into();
            np.stream_title = Some("Song".into());
            np.event = Some("Fajr".into());
        }
        let f = fetch_shape(r, "/api/v1/audio/nowplaying").await;
        section("/api/v1/audio/nowplaying [Radio, Gebetsruf]", &f, &mut text);

        app.state.plan.write().source = "livetv:tv1".into();
        *app.state.now_playing.write() = crate::audio::NowPlaying::default();
        let status = Some(crate::media::pipeline::Status {
            id: "tv1".into(),
            generation: 1,
            height: Some(1080),
            video_format: String::new(),
            audio_format: String::new(),
            is_live: true,
            ready: true,
            p0_ms: None,
            restarts: 0,
            last_error: None,
            retry_at_ms: None,
            halted: false,
            cached: false,
        });
        crate::plugins::livetv_of(&app.state)
            .tv
            .set_status(status.clone());
        crate::plugins::mecca_set_status(&app.state, status);
        let f = fetch_shape(r, "/api/v1/audio/nowplaying").await;
        section("/api/v1/audio/nowplaying [Live TV, Mekka]", &f, &mut text);

        assert_snapshot("api_shapes_optional.txt", &text);
    }

    /// The snapshot only says `null` or object for `media_disk`; if it is an object on this
    /// host, its fields are checked here.
    fn assert_media_disk(status: &Shape) {
        let Shape::Object(fields) = status else {
            panic!("/api/v1/status is not an object");
        };
        let md = fields
            .iter()
            .find(|(k, _)| k == "media_disk")
            .map(|(_, f)| f)
            .expect("field media_disk");
        match md {
            Shape::Null => {}
            Shape::Object(f) => {
                let want = ["avail_bytes", "free_percent", "total_bytes"]
                    .map(|k| (k.to_string(), Shape::Number))
                    .to_vec();
                assert_eq!(f, &want, "fields of media_disk");
            }
            other => panic!("media_disk: unexpected shape {other:?}"),
        }
    }

    /// Completeness: every `GET /api/…` route (and `/healthz`) is either pinned or excluded
    /// with a reason, so a new GET route forces a deliberate decision.
    #[test]
    fn every_get_api_route_is_covered_or_excluded_with_a_reason() {
        let covered: BTreeSet<&str> = ENDPOINTS.iter().map(|e| e.route).collect();
        let excluded: BTreeSet<&str> = EXCLUDED.iter().map(|(r, _)| *r).collect();
        assert_eq!(covered.len(), ENDPOINTS.len(), "endpoint listed twice");
        let both: Vec<_> = covered.intersection(&excluded).collect();
        assert!(both.is_empty(), "covered and excluded: {both:?}");

        let routes = super::routes::snapshot_routes();
        let get_api: BTreeSet<&str> = routes
            .iter()
            .filter_map(|z| z.strip_prefix("GET "))
            .filter(|p| p.starts_with("/api/") || *p == "/healthz")
            .collect();
        let known: BTreeSet<&str> = covered.union(&excluded).copied().collect();
        let missing: Vec<_> = get_api.difference(&known).collect();
        assert!(
            missing.is_empty(),
            "GET routes without a response shape snapshot and without a reason: {missing:?}; \
             list them in ENDPOINTS or EXCLUDED (behaviour_snapshots.rs)"
        );
        let orphaned: Vec<_> = known.difference(&get_api).collect();
        assert!(
            orphaned.is_empty(),
            "listed, but no longer a GET route: {orphaned:?}"
        );
    }

    /// The shape reader itself: it keeps the order and drops the values.
    #[test]
    fn shape_keeps_the_order_and_drops_the_values() {
        let a: Shape =
            serde_json::from_str(r#"{"b":1,"a":{"z":null,"y":[{"k":"v"},{"k":"w"}]}}"#).unwrap();
        let mut s = String::new();
        a.children(0, &mut s);
        assert_eq!(
            s,
            "b: number\na: object\n  z: null\n  y: array of object\n    k: string\n"
        );
        // A different order is a different shape.
        let b: Shape = serde_json::from_str(r#"{"a":{"z":null,"y":[{"k":"v"}]},"b":2}"#).unwrap();
        assert_ne!(a, b);
        // Mixed arrays show each shape separately.
        let m: Shape = serde_json::from_str(r#"[{"q":1},{"q":null}]"#).unwrap();
        assert_eq!(m.kind(), "array of 2 Formen");
        // Optional fields: `null` and the given type match, others do not.
        let opt = |j: &str| {
            let f: Shape = serde_json::from_str(j).unwrap();
            f.with_optional(&[("q", "number")])
        };
        assert_eq!(opt(r#"{"q":1}"#), opt(r#"{"q":null}"#));
        assert_ne!(opt(r#"{"q":"1"}"#), opt(r#"{"q":null}"#));
        let d = line_diff("a\nb\nc\n", "a\nx\nc\n");
        assert!(d.contains("- (snapshot, line   2) b") && d.contains("+ (actual, line   2)   x"));
    }
}

// ------------------------------ 4. Error envelope -----------------------------

/// Pins the error responses as they are, including the known difference between `JsonBody`
/// and `Json` (see below).
mod errors {
    use super::*;

    /// The one error envelope: `{"error":{"message":"…"}}`, plus `code` and `values` for known messages.
    fn assert_envelope(r: &Raw, at: &str) -> String {
        assert_eq!(
            r.header(header::CONTENT_TYPE),
            Some("application/json"),
            "{at}"
        );
        let text = r.text();
        let v: serde_json::Value =
            serde_json::from_str(&text).unwrap_or_else(|e| panic!("{at}: not JSON ({e}): {text}"));
        let outer = v.as_object().unwrap_or_else(|| panic!("{at}: {text}"));
        assert_eq!(outer.keys().collect::<Vec<_>>(), ["error"], "{at}");
        let inner = outer["error"]
            .as_object()
            .unwrap_or_else(|| panic!("{at}: {text}"));
        let keys: Vec<_> = inner.keys().collect();
        assert!(
            keys == ["message"] || keys == ["code", "message", "values"],
            "{at}: {keys:?}"
        );
        let msg = inner["message"]
            .as_str()
            .unwrap_or_else(|| panic!("{at}: message is not a string: {text}"));
        assert!(!msg.is_empty(), "{at}: empty message");
        // The compact shape without whitespace.
        assert_eq!(text, v.to_string(), "{at}");
        msg.to_string()
    }

    /// Unknown path: axum's default fallback, 404 with an empty body and no content type (so
    /// not the JSON envelope). Known path with a wrong method: 405, empty body, `Allow` header.
    #[tokio::test]
    async fn unknown_route_is_404_without_body_or_envelope() {
        let app = TestApp::new();
        for (method, uri) in [
            (Method::GET, "/api/v1/does-not-exist"),
            (Method::POST, "/api/v1/does-not-exist"),
            (Method::GET, "/does-not-exist"),
        ] {
            let r = raw(&app.router, build_request(method.clone(), uri, None)).await;
            assert_eq!(r.status, StatusCode::NOT_FOUND, "{method} {uri}");
            assert!(r.body.is_empty(), "{method} {uri}: {}", r.text());
            assert_eq!(r.header(header::CONTENT_TYPE), None, "{method} {uri}");
        }
        let r = raw(
            &app.router,
            build_request(Method::DELETE, "/api/v1/events", None),
        )
        .await;
        assert_eq!(r.status, StatusCode::METHOD_NOT_ALLOWED);
        assert!(r.body.is_empty());
        assert_eq!(r.header(header::ALLOW), Some("GET,HEAD,POST"));
        assert_eq!(r.header(header::CONTENT_TYPE), None);
    }

    /// A 404 from a handler (known route, unknown resource) does carry the envelope, which
    /// tells the two apart.
    #[tokio::test]
    async fn handler_404_carries_the_envelope() {
        let app = TestApp::new();
        let r = get(&app.router, "/api/v1/playlists/does-not-exist/tracks").await;
        assert_eq!(r.status, StatusCode::NOT_FOUND);
        assert_eq!(assert_envelope(&r, "handler 404"), "unknown playlist");
    }

    /// (case, content type, body)
    const BROKEN: &[(&str, Option<&str>, &str)] = &[
        ("syntax error", Some("application/json"), "{broken"),
        (
            "wrong type",
            Some("application/json"),
            r#"{"enabled":"yes"}"#,
        ),
        ("required field missing", Some("application/json"), "{}"),
        ("no Content-Type", None, r#"{"enabled":true}"#),
    ];

    /// `JsonBody` (api/shared.rs): every rejected body is a 400 in the envelope.
    /// Endpoint: `POST /api/v1/audio/normalize` (`JsonBody<NormalizeDto>`).
    #[tokio::test]
    async fn jsonbody_endpoint_rejects_broken_json_with_400_and_envelope() {
        let app = TestApp::new();
        let prefixes = [
            "Failed to parse the request body as JSON",
            "Failed to deserialize the JSON body into the target type",
            "Failed to deserialize the JSON body into the target type",
            "Expected request with `Content-Type: application/json`",
        ];
        for ((at, ct, body), prefix) in BROKEN.iter().zip(prefixes) {
            let r = raw(
                &app.router,
                with_body(Method::POST, "/api/v1/audio/normalize", *ct, body),
            )
            .await;
            assert_eq!(r.status, StatusCode::BAD_REQUEST, "{at}: {}", r.text());
            let msg = assert_envelope(&r, at);
            assert!(msg.starts_with(prefix), "{at}: {msg}");
        }
        // None of it changed the state (default: normalization on).
        let r = get(&app.router, "/api/v1/audio/normalize").await;
        assert_eq!(r.text(), r#"{"enabled":true}"#);
    }

    /// Known inconsistency: endpoints with axum's plain `Json` extractor return its default
    /// rejections, 400/422/415 as plain text without the envelope. This is the current
    /// contract, not the goal; whoever unifies it changes the behaviour and this test.
    /// Endpoint: `POST /api/v1/events` (`Json<EventIn>`, api/events.rs).
    #[tokio::test]
    async fn json_endpoint_rejects_broken_json_in_plain_text() {
        let app = TestApp::new();
        let cases: [(&str, Option<&'static str>, &str, StatusCode, &str); 4] = [
            (
                "syntax error",
                Some("application/json"),
                "{broken",
                StatusCode::BAD_REQUEST,
                "Failed to parse the request body as JSON",
            ),
            (
                "wrong type",
                Some("application/json"),
                r#"{"actor":1,"category":"desk","action":"up"}"#,
                StatusCode::UNPROCESSABLE_ENTITY,
                "Failed to deserialize the JSON body into the target type",
            ),
            (
                "required field missing",
                Some("application/json"),
                r#"{"actor":"routine","category":"desk"}"#,
                StatusCode::UNPROCESSABLE_ENTITY,
                "Failed to deserialize the JSON body into the target type",
            ),
            (
                "no Content-Type",
                None,
                r#"{"actor":"routine","category":"desk","action":"up"}"#,
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "Expected request with `Content-Type: application/json`",
            ),
        ];
        for (at, ct, body, status, prefix) in cases {
            let r = raw(
                &app.router,
                with_body(Method::POST, "/api/v1/events", ct, body),
            )
            .await;
            assert_eq!(r.status, status, "{at}: {}", r.text());
            assert_eq!(
                r.header(header::CONTENT_TYPE),
                Some("text/plain; charset=utf-8"),
                "{at}"
            );
            let text = r.text();
            assert!(text.starts_with(prefix), "{at}: {text}");
            assert!(
                serde_json::from_str::<serde_json::Value>(&text).is_err(),
                "{at}: the response is JSON now; was the envelope unified? {text}"
            );
        }
        // Nothing was stored.
        assert_eq!(get(&app.router, "/api/v1/events").await.text(), "[]");
    }

    /// Rejected by the handler (valid JSON, invalid value): 400 in the envelope on both kinds
    /// of endpoint.
    #[tokio::test]
    async fn invalid_value_is_400_with_envelope_on_both_kinds_of_endpoint() {
        let app = TestApp::new();
        let r = raw(
            &app.router,
            with_body(
                Method::POST,
                "/api/v1/events",
                Some("application/json"),
                r#"{"actor":"routine","category":"x","action":"up"}"#,
            ),
        )
        .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST);
        assert_eq!(assert_envelope(&r, "Json endpoint"), "unknown category");

        let r = raw(
            &app.router,
            with_body(
                Method::POST,
                "/api/v1/audio/sleep",
                Some("application/json"),
                "{}",
            ),
        )
        .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST);
        assert_eq!(
            assert_envelope(&r, "JsonBody endpoint"),
            "minutes (1–720), end_of_track or off required"
        );
    }
}

// ------------------------------ 5. Embedded assets ----------------------------

/// Every embedded file, byte for byte the same as the file in `web/`. A wrong `include_*!`
/// path is noticed even if it happens to point to another existing file.
mod assets {
    use super::*;
    use crate::assets::tests::private_cache;

    const HTML: &str = "text/html; charset=utf-8";
    const JS: &str = "text/javascript; charset=utf-8";
    const CSS: &str = "text/css; charset=utf-8";
    const REVALIDATE: &str = "no-cache";
    const WEEK: &str = "public, max-age=604800";

    /// (URL, file relative to `web/`, Content-Type, Cache-Control) of all embedded assets
    /// except the settings modules and `web/pages/`, which are listed from disk.
    const ASSETS: &[(&str, &str, &str, &str)] = &[
        ("/", "index.html", HTML, REVALIDATE),
        ("/login", "login.html", HTML, REVALIDATE),
        ("/home", "settings/app.html", HTML, REVALIDATE),
        ("/start", "start.html", HTML, REVALIDATE),
        (
            "/settings/settings.css",
            "settings/settings.css",
            "text/css; charset=utf-8",
            REVALIDATE,
        ),
        (
            "/settings/logo-srf1.svg",
            "settings/logo-srf1.svg",
            "image/svg+xml",
            WEEK,
        ),
        (
            "/settings/logo-90s90s.png",
            "settings/logo-90s90s.png",
            "image/png",
            WEEK,
        ),
        (
            "/settings/logo-radio.svg",
            "settings/logo-radio.svg",
            "image/svg+xml",
            WEEK,
        ),
        (
            "/manifest.webmanifest",
            "manifest.webmanifest",
            "application/manifest+json",
            REVALIDATE,
        ),
        ("/sw.js", "sw.js", "text/javascript", REVALIDATE),
        (
            "/ext/pidash-tv/updates.xml",
            "ext/pidash-tv/updates.xml",
            "text/xml; charset=utf-8",
            REVALIDATE,
        ),
        (
            "/ext/pidash-tv/pidash-tv.crx",
            "ext/pidash-tv/pidash-tv.crx",
            "application/x-chrome-extension",
            REVALIDATE,
        ),
        ("/livetv.js", "livetv.js", JS, REVALIDATE),
        (
            "/vendor/hls.light.min.js",
            "vendor/hls.light.min.js",
            JS,
            REVALIDATE,
        ),
        (
            "/icons/favicon.svg",
            "icons/favicon.svg",
            "image/svg+xml",
            WEEK,
        ),
        (
            "/icons/favicon-32.png",
            "icons/favicon-32.png",
            "image/png",
            WEEK,
        ),
        (
            "/icons/google-g.png",
            "icons/google-g.png",
            "image/png",
            WEEK,
        ),
        (
            "/icons/icon-192.png",
            "icons/icon-192.png",
            "image/png",
            WEEK,
        ),
        (
            "/icons/icon-512.png",
            "icons/icon-512.png",
            "image/png",
            WEEK,
        ),
        (
            "/icons/apple-touch-icon.png",
            "icons/apple-touch-icon.png",
            "image/png",
            WEEK,
        ),
        ("/bg/bg-dark.jpg", "bg/bg-dark.jpg", "image/jpeg", WEEK),
    ];

    /// Files in `web/` that are deliberately not served (license text, unused light
    /// background).
    const NOT_SERVED: &[&str] = &["bg/bg-light.jpg", "vendor/hls.js-LICENSE"];

    /// Directories that `ServeDir` serves from disk (not embedded; `media/` is not even
    /// committed).
    const FROM_DISK: &[&str] = &["fonts", "media"];

    fn static_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("web")
    }

    /// All files in `dir` as sorted paths relative to `web/`.
    fn files(dir: &Path, out: &mut BTreeSet<String>) {
        for e in std::fs::read_dir(dir).expect("read web/") {
            let p = e.expect("read entry").path();
            let rel = p
                .strip_prefix(static_dir())
                .expect("in web/")
                .to_string_lossy()
                .replace('\\', "/");
            if p.is_dir() {
                if !FROM_DISK.contains(&rel.as_str()) {
                    files(&p, out);
                }
            } else {
                out.insert(rel);
            }
        }
    }

    /// How every embedded file must be served: the fixed table plus all files in
    /// `web/settings/js/` and `web/pages/` (URL = `/` + path).
    fn expected() -> Vec<(String, String, &'static str, &'static str)> {
        let mut all = BTreeSet::new();
        files(&static_dir(), &mut all);
        let mut out: Vec<_> = ASSETS
            .iter()
            .map(|(url, rel, ct, cc)| (url.to_string(), rel.to_string(), *ct, *cc))
            .collect();
        for rel in all.iter().filter(|r| r.starts_with("settings/js/")) {
            assert!(rel.ends_with(".js"), "not JS in settings/js/: {rel}");
            out.push((format!("/{rel}"), rel.clone(), JS, REVALIDATE));
        }
        for rel in all.iter().filter(|r| r.starts_with("pages/")) {
            let ct = if rel.ends_with(".css") { CSS } else { JS };
            assert!(
                rel.ends_with(".js") || rel.ends_with(".css"),
                "neither JS nor CSS in pages/: {rel}"
            );
            out.push((format!("/{rel}"), rel.clone(), ct, REVALIDATE));
        }
        out
    }

    /// File revision that the page `uri` names in its links (`/r/<revision>`).
    async fn revision(app: &Router, uri: &str) -> String {
        let html = get(app, uri).await.text();
        let (_, rest) = html.split_once("\"/r/").expect("link with a revision");
        format!("/r/{}", rest.split('/').next().unwrap())
    }

    /// With a revision in the address: the same bytes as without, cacheable forever, for every
    /// module and stylesheet; a forgotten one would be a 404 in the browser.
    #[tokio::test]
    async fn address_with_revision_serves_the_same_bytes_forever() {
        let app = TestApp::new();
        let rev = revision(&app.router, "/home").await;
        assert_eq!(
            rev,
            revision(&app.router, "/").await,
            "one revision for everything"
        );
        let without_revision = ["/sw.js", "/vendor/hls.light.min.js"];
        let urls = expected()
            .into_iter()
            .map(|(url, ..)| url)
            .filter(|u| u.ends_with(".js") || u.ends_with(".css"))
            .filter(|u| !without_revision.contains(&u.as_str()))
            .chain(["/fonts/base.css".into(), "/fonts/alexandria.css".into()]);
        for url in urls {
            let (plain, versioned) = (
                get(&app.router, &url).await,
                get(&app.router, &format!("{rev}{url}")).await,
            );
            assert_eq!(versioned.status, StatusCode::OK, "{url}");
            assert!(
                versioned.body == plain.body && !versioned.body.is_empty(),
                "{url}"
            );
            let want = private_cache(&url, "public, max-age=31536000, immutable");
            assert_eq!(
                versioned.header(header::CACHE_CONTROL),
                Some(&*want),
                "{url}"
            );
            let ct = if url.ends_with(".css") { CSS } else { JS };
            assert_eq!(versioned.header(header::CONTENT_TYPE), Some(ct), "{url}");
        }
    }

    /// Every link to CSS and JS on the pages carries the revision and leads to a file.
    #[tokio::test]
    async fn pages_only_link_to_files_with_a_revision() {
        let app = TestApp::new();
        for (uri, at_least) in [("/", 15), ("/home", 30)] {
            let html = get(&app.router, uri).await.text();
            let refs: Vec<_> = html
                .split('"')
                .filter(|s| s.starts_with('/') && (s.ends_with(".js") || s.ends_with(".css")))
                .collect();
            assert!(refs.len() >= at_least, "{uri}: {} links", refs.len());
            for r in refs {
                assert!(r.starts_with("/r/"), "{uri}: {r} without a revision");
                assert_eq!(get(&app.router, r).await.status, StatusCode::OK, "{r}");
            }
            // The same for composed addresses (modules per section).
            assert!(!html.contains("\"/settings/js/"), "{uri}");
        }
    }

    /// Unknown revision (a page from before an update, or after a rollback): 404 without
    /// caching, never the current file and never `immutable`.
    #[tokio::test]
    async fn unknown_revision_is_404_and_is_not_cached() {
        let app = TestApp::new();
        let rev = revision(&app.router, "/home").await;
        for uri in [
            "/r/0000000000000000/settings/js/pages/app.js".into(),
            "/r/x/livetv.js".into(),
            format!("{rev}/settings/js/does-not-exist.js"),
            format!("{rev}/index.html"),
            format!("{rev}/settings/js/%2e%2e/settings.css"),
        ] {
            let r = get(&app.router, &uri).await;
            assert_eq!(r.status, StatusCode::NOT_FOUND, "{uri}");
            assert_eq!(r.header(header::CACHE_CONTROL), Some("no-store"), "{uri}");
        }
    }

    /// Every embedded asset: 200, expected type, cache header, ETag, and the same bytes as the
    /// file on disk (pages: except for the revision and the texts).
    #[tokio::test]
    async fn every_embedded_asset_has_the_right_type_cache_header_and_content() {
        let app = TestApp::new();
        let expected = expected();
        assert!(
            expected.len() > ASSETS.len() + 30,
            "settings modules not found ({} assets)",
            expected.len()
        );
        let texts = crate::i18n::parse(include_str!("../web/settings/js/i18n/en.js"));
        let rev = revision(&app.router, "/home").await;
        for (url, rel, ct, cc) in expected {
            let mut r = get(&app.router, &url).await;
            if ct == HTML {
                r.body = r.text().replace(&rev, "").into_bytes();
            }
            assert_eq!(r.status, StatusCode::OK, "{url}");
            assert_eq!(r.header(header::CONTENT_TYPE), Some(ct), "{url}");
            let cc = private_cache(&url, cc);
            assert_eq!(r.header(header::CACHE_CONTROL), Some(&*cc), "{url}");
            let tagged = r
                .header(header::ETAG)
                .is_some_and(|e| e.starts_with("W/\""));
            // The answer for Chrome depends on the host, so it has no ETag.
            assert_eq!(tagged, !rel.ends_with("updates.xml"), "{url}: ETag");
            let disk = std::fs::read(static_dir().join(&rel))
                .unwrap_or_else(|e| panic!("web/{rel} not readable: {e}"));
            let disk = match rel.ends_with("updates.xml") {
                // It contains the address it was requested from.
                true => String::from_utf8(disk)
                    .unwrap()
                    .replace("{host}", "localhost")
                    .into_bytes(),
                false if ct == HTML || rel.ends_with(".webmanifest") => {
                    let mut text =
                        crate::pages::plugin_parts(std::str::from_utf8(&disk).unwrap(), "");
                    // Without the font in the HTML, the wall display uses the free one.
                    if rel == "index.html" {
                        let font = crate::appearance::screens_default();
                        if font != crate::appearance::RLEUD {
                            text = crate::appearance::page_html(&rel, &text, font);
                        }
                    }
                    crate::i18n::fill(&text, "en", &texts).into_bytes()
                }
                false => disk,
            };
            assert!(!disk.is_empty(), "web/{rel} is empty");
            assert!(
                r.body == disk,
                "{url}: served content ({} bytes) != web/{rel} ({} bytes); does the include path \
                 point to the wrong file?",
                r.body.len(),
                disk.len()
            );
        }
    }

    /// Completeness: every file in `web/` (except the `ServeDir` directories) is either an
    /// expected asset or explicitly listed as not served. A new file cannot go unnoticed
    /// without a route, and a deleted one cannot linger in the table.
    #[test]
    fn every_file_in_web_is_listed_as_an_asset_or_an_exception() {
        let mut on_disk = BTreeSet::new();
        files(&static_dir(), &mut on_disk);
        let mut listed: BTreeSet<String> =
            expected().into_iter().map(|(_, rel, _, _)| rel).collect();
        assert_eq!(
            listed.len(),
            expected().len(),
            "a file is listed twice as an asset"
        );
        for rel in NOT_SERVED {
            assert!(
                listed.insert(rel.to_string()),
                "{rel} is both an asset and an exception"
            );
        }
        let unlisted: Vec<_> = on_disk.difference(&listed).collect();
        assert!(
            unlisted.is_empty(),
            "files in web/ without an entry in ASSETS/NOT_SERVED (behaviour_snapshots.rs): \
             {unlisted:?}"
        );
        let without_file: Vec<_> = listed.difference(&on_disk).collect();
        assert!(
            without_file.is_empty(),
            "listed, but not in web/: {without_file:?}"
        );
    }

    /// Files that are not embedded stay unreachable, so the whole `web/` tree is never served
    /// by accident.
    #[tokio::test]
    async fn files_that_are_not_embedded_are_404() {
        let app = TestApp::new();
        for uri in [
            "/bg/bg-light.jpg",
            "/vendor/hls.js-LICENSE",
            "/index.html",
            "/web/index.html",
            "/settings/app.html",
            "/pages/",
            "/pages/dashboard/",
            "/pages/dashboard/does-not-exist.js",
            "/pages/%2e%2e/index.html",
        ] {
            assert_eq!(
                get(&app.router, uri).await.status,
                StatusCode::NOT_FOUND,
                "{uri}"
            );
        }
    }
}
