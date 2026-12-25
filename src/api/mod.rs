//! HTTP handlers. [`router`] returns all `/api` and `/api/v1` routes; `router.rs` merges them
//! into the complete router.
//!
//! There is one submodule per domain; [`shared`] holds the helpers used by several of them.

use std::sync::Arc;

use crate::AppState;

pub(crate) mod appearance;
pub(crate) mod audio;
mod backup;
mod bluetooth;
mod devices;
mod events;
mod library;
mod lights;
pub(crate) mod login;
mod player;
mod plugins;
mod profile;
mod shared;
mod start;
mod system;
mod update;

/// All API routes (need the `AppState`, which `router.rs` sets with `with_state`).
pub fn router() -> axum::Router<Arc<AppState>> {
    axum::Router::new()
        // For external monitoring: 200 or 503, see `health::healthz`.
        .route("/healthz", axum::routing::get(crate::health::healthz))
        .merge(crate::problems::router())
        .merge(system::router())
        .merge(audio::router())
        .merge(lights::router())
        .merge(devices::router())
        .merge(bluetooth::router())
        .merge(start::router())
        .merge(events::router())
        .merge(library::router())
        .merge(appearance::router())
        .merge(player::router())
        .merge(plugins::router())
        .merge(profile::router())
        .merge(backup::router())
        .merge(update::router())
}

/// Integration tests against the real router (harness `test_support`): event log API, CSRF and
/// token matrix across all mutating methods, and the health route.
#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use axum::http::{header, HeaderValue, Method, StatusCode};
    use serde_json::{json, Value};

    use crate::infra::Infra;
    use crate::request::RequestPolicy;
    use crate::test_support::{build_request, request, send, test_state, TestApp};
    use crate::web::HostAllow;

    /// Router with its own request policy (token, extension allowlist).
    fn app_with_policy(policy: RequestPolicy) -> axum::Router {
        let (mut state, _rx) = test_state();
        Arc::get_mut(&mut state)
            .expect("fresh state, not shared yet")
            .infra = Infra::with_policy(policy);
        // Keys only work once there is an account.
        crate::login::tests::signed_in(&state);
        crate::build_router(state, HostAllow::from_hosts(&["localhost"]))
    }

    fn ingest(body: Value) -> Option<Value> {
        Some(body)
    }

    // ---------------- /api/v1/events ----------------

    #[tokio::test]
    async fn events_list_starts_empty() {
        let app = TestApp::new();
        let (s, b) = request(&app.router, Method::GET, "/api/v1/events", None).await;
        assert_eq!((s, b), (StatusCode::OK, json!([])));
    }

    #[tokio::test]
    async fn events_ingest_and_filter() {
        let app = TestApp::new();
        for (actor, cat, act) in [
            ("routine", "desk", "up"),
            ("external", "light", "on"),
            ("routine", "desk", "down"),
        ] {
            let (s, b) = request(
                &app.router,
                Method::POST,
                "/api/v1/events",
                ingest(json!({"actor": actor, "category": cat, "action": act})),
            )
            .await;
            assert_eq!(s, StatusCode::OK, "{b}");
        }
        let count = |q: &'static str| {
            let router = app.router.clone();
            async move {
                let (_, b) =
                    request(&router, Method::GET, &format!("/api/v1/events{q}"), None).await;
                b.as_array().expect("array").len()
            }
        };
        assert_eq!(count("").await, 3);
        assert_eq!(count("?category=desk").await, 2);
        assert_eq!(count("?actor=external").await, 1);
        assert_eq!(count("?category=desk&actor=external").await, 0);
        // Unknown filter values are ignored (they do not mean "empty").
        assert_eq!(count("?category=no-such-category").await, 3);
        assert_eq!(count("?actor=root").await, 3);
        // The limit is clamped (1 to 500).
        assert_eq!(count("?limit=1").await, 1);
        assert_eq!(count("?limit=0").await, 1);
        assert_eq!(count("?limit=-5").await, 1);
        assert_eq!(count("?limit=100000").await, 3);
    }

    #[tokio::test]
    async fn events_ingest_validation() {
        let app = TestApp::new();
        let post = |body: Value| {
            let router = app.router.clone();
            async move { request(&router, Method::POST, "/api/v1/events", Some(body)).await }
        };
        // The actor must be on the narrow ingest allowlist.
        let (s, b) = post(json!({"actor":"manual","category":"desk","action":"up"})).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        assert!(b["error"]["message"]
            .as_str()
            .unwrap()
            .contains("not allowed"));
        // Unknown category.
        let (s, b) = post(json!({"actor":"routine","category":"x","action":"up"})).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        assert_eq!(b["error"]["message"], "unknown category");
        // Empty or blank action.
        let (s, b) = post(json!({"actor":"routine","category":"desk","action":"   "})).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        assert_eq!(b["error"]["message"], "action is missing");
        // Missing field: rejected by the extractor in the same envelope.
        let (s, b) = post(json!({"actor":"routine","category":"desk"})).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        assert!(b["error"]["message"].is_string(), "{b}");
        // None of these were stored.
        let (_, list) = request(&app.router, Method::GET, "/api/v1/events", None).await;
        assert_eq!(list, json!([]));
    }

    #[tokio::test]
    async fn events_ingest_truncates_and_clamps_timestamps() {
        let app = TestApp::new();
        let (s, _) = request(
            &app.router,
            Method::POST,
            "/api/v1/events",
            ingest(json!({
                "actor": "routine", "category": "desk",
                "action": "a".repeat(200), "detail": "d".repeat(1000),
                "result": "r".repeat(200),
                "ts": 99_999_999_999i64, // far in the future -> "now"
            })),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let (_, list) = request(&app.router, Method::GET, "/api/v1/events", None).await;
        let e = &list[0];
        assert_eq!(e["action"].as_str().unwrap().chars().count(), 64);
        assert_eq!(e["detail"].as_str().unwrap().chars().count(), 256);
        assert_eq!(e["result"].as_str().unwrap().chars().count(), 64);
        let ts = e["ts"].as_i64().unwrap();
        assert!((ts - crate::db::now()).abs() < 10, "ts={ts}");
        assert_eq!(e["source"], "ingest");
    }

    // ---------------- CSRF matrix on the real router ----------------

    #[tokio::test]
    async fn cross_origin_put_patch_delete_is_403() {
        let app = TestApp::new();
        for m in [Method::PUT, Method::PATCH, Method::DELETE, Method::POST] {
            let mut req = build_request(m.clone(), "/api/v1/events", Some(json!({})));
            req.headers_mut().insert(
                header::ORIGIN,
                HeaderValue::from_static("https://evil.example"),
            );
            assert_eq!(
                send(&app.router, req).await.status,
                StatusCode::FORBIDDEN,
                "{m}"
            );
        }
    }

    #[tokio::test]
    async fn same_origin_and_no_origin_pass_the_guard() {
        let app = TestApp::new();
        // Same origin (Origin host == Host `localhost`).
        let mut req = build_request(
            Method::POST,
            "/api/v1/events",
            ingest(json!({"actor":"routine","category":"desk","action":"up"})),
        );
        req.headers_mut()
            .insert(header::ORIGIN, HeaderValue::from_static("http://localhost"));
        assert_eq!(send(&app.router, req).await.status, StatusCode::OK);
        // Origin `null` (sandboxed iframe) -> 403.
        let mut req = build_request(Method::DELETE, "/api/v1/events", None);
        req.headers_mut()
            .insert(header::ORIGIN, HeaderValue::from_static("null"));
        assert_eq!(send(&app.router, req).await.status, StatusCode::FORBIDDEN);
        // DELETE without Origin passes the guard (the route has no DELETE -> 405).
        let (s, _) = request(&app.router, Method::DELETE, "/api/v1/events", None).await;
        assert_eq!(s, StatusCode::METHOD_NOT_ALLOWED);
    }

    #[tokio::test]
    async fn api_token_works_on_the_real_router() {
        let router = app_with_policy(RequestPolicy::from_values(Some("s3cret"), None));
        let body = ingest(json!({"actor":"routine","category":"desk","action":"up"}));
        // No header -> 401, wrong token -> 401.
        let (s, b) = request(&router, Method::POST, "/api/v1/events", body.clone()).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
        assert!(b["error"]["message"].is_string());
        let mut req = build_request(Method::POST, "/api/v1/events", body.clone());
        req.headers_mut().insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer nope"),
        );
        assert_eq!(send(&router, req).await.status, StatusCode::UNAUTHORIZED);
        // Correct token -> 200.
        let mut req = build_request(Method::POST, "/api/v1/events", body);
        req.headers_mut().insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer s3cret"),
        );
        assert_eq!(send(&router, req).await.status, StatusCode::OK);
        // Reading needs credentials, too; only the health route stays open.
        let (s, _) = request(&router, Method::GET, "/api/v1/events", None).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
        let (s, _) = request(&router, Method::GET, "/healthz", None).await;
        assert_eq!(s, StatusCode::OK);
    }

    #[tokio::test]
    async fn extension_allowlist_on_the_real_router() {
        let router = app_with_policy(RequestPolicy::from_values(Some("s3cret"), Some("goodid")));
        let with_origin = |origin: &'static str| {
            let mut req = build_request(
                Method::POST,
                "/api/v1/events",
                ingest(json!({"actor":"external","category":"desk","action":"x"})),
            );
            let key = HeaderValue::from_static("Bearer s3cret");
            req.headers_mut().insert(header::AUTHORIZATION, key);
            req.headers_mut()
                .insert(header::ORIGIN, HeaderValue::from_static(origin));
            req
        };
        assert_eq!(
            send(&router, with_origin("chrome-extension://goodid"))
                .await
                .status,
            StatusCode::OK
        );
        assert_eq!(
            send(&router, with_origin("chrome-extension://evilid"))
                .await
                .status,
            StatusCode::FORBIDDEN
        );
    }

    // ---------------- /healthz ----------------

    #[tokio::test]
    async fn healthz_is_reachable_through_the_router() {
        let app = TestApp::new();
        let (s, b) = request(&app.router, Method::GET, "/healthz", None).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert_eq!(b["status"], "ok");
    }
}
