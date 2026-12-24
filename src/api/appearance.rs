//! Reads and sets the font choice (Settings → Appearance), see [`crate::appearance`].

use std::sync::Arc;

use axum::extract::{Query, State};
use axum::Json;
use serde::{Deserialize, Serialize};

use super::shared::{declared_actor, ActorParam, JsonBody};
use crate::appearance::{known, screens_default, Appearance, KV_APP, KV_SCREENS, RLEUD};
use crate::bus::LiveEvent;
use crate::error::AppError;
use crate::{db, AppState};

pub(super) fn router() -> axum::Router<Arc<AppState>> {
    axum::Router::new().route(
        "/api/v1/appearance",
        axum::routing::get(api_get).post(api_set),
    )
}

#[derive(Serialize)]
struct Current {
    #[serde(flatten)]
    now: Appearance,
    /// Whether this device has the Rleud font.
    rleud: bool,
}

async fn api_get(State(state): State<Arc<AppState>>) -> Json<Current> {
    Json(Current {
        now: Appearance::of(&state.db),
        rleud: screens_default() == RLEUD,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Choice {
    app: Option<String>,
    screens: Option<String>,
}

async fn api_set(
    State(state): State<Arc<AppState>>,
    Query(ap): Query<ActorParam>,
    JsonBody(c): JsonBody<Choice>,
) -> Result<Json<Appearance>, AppError> {
    let check = |key, id: Option<String>, default: Option<&'static str>| match id {
        None => Ok(None),
        Some(id) => known(key, &id)
            .or(default.filter(|d| *d == id))
            .map(Some)
            .ok_or_else(|| AppError::BadRequest("unknown font".into())),
    };
    let new = [
        (KV_APP, check(KV_APP, c.app, None)?),
        (
            KV_SCREENS,
            check(KV_SCREENS, c.screens, Some(screens_default()))?,
        ),
    ];
    let before = Appearance::of(&state.db);
    for (key, id) in new {
        if let Some(id) = id {
            db::try_kv_set(&state.db, key, id)?;
        }
    }
    let now = Appearance::of(&state.db);
    if now != before {
        db::log_event(
            &state.db,
            declared_actor(&ap),
            "settings",
            "font",
            Some(&format!("app {}, screens {}", now.app, now.screens)),
            Some("ok"),
            "intern",
        );
        state.infra.live.publish(LiveEvent::Appearance(now));
    }
    Ok(Json(now))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::appearance::FONTS;
    use crate::test_support::{build_request, request, send, TestApp};
    use axum::http::{Method, StatusCode};
    use serde_json::json;

    const URI: &str = "/api/v1/appearance";

    async fn page(app: &TestApp, uri: &str) -> String {
        let r = send(&app.router, build_request(Method::GET, uri, None)).await;
        assert_eq!(r.status, StatusCode::OK, "{uri}");
        r.body.as_str().unwrap().into()
    }

    #[tokio::test]
    async fn choice_applies_to_html_at_once_and_default_leaves_it_unchanged() {
        let app = TestApp::new();
        let (_, v) = request(&app.router, Method::GET, URI, None).await;
        assert_eq!(
            v,
            json!({"app": "system", "screens": screens_default(), "rleud": screens_default() == RLEUD})
        );
        let (home, wall) = (page(&app, "/home").await, page(&app, "/").await);
        assert!(
            home.contains("/fonts/system.css")
                && wall.contains("Rleud-Medium.woff2") == (screens_default() == RLEUD)
        );
        assert!(!wall.contains("/fonts/system"));

        let mut live = app.state.infra.live.subscribe();
        for f in FONTS {
            let screens = known(KV_SCREENS, f.id).unwrap_or(screens_default());
            let body = json!({"app": f.id, "screens": screens});
            let (st, v) = request(&app.router, Method::POST, URI, Some(body.clone())).await;
            assert_eq!((st, v), (StatusCode::OK, body));
            // The defaults already apply: no change, no event.
            if (f.id, screens) != ("system", screens_default()) {
                let now = Appearance::of(&app.state.db);
                assert_eq!(live.recv().await.unwrap(), LiveEvent::Appearance(now));
            }
            for (uri, files) in [
                ("/home", f.app),
                ("/login", f.app),
                ("/start", f.app),
                ("/", f.screens),
            ] {
                if uri == "/" && files.is_empty() {
                    continue; // app-only font: the wall display keeps its own
                }
                let html = page(&app, uri).await;
                assert_eq!(html.matches(".woff2\"").count(), files.len(), "{uri}");
                assert!(html.contains(&format!("/fonts/{}.css", f.id)), "{uri}");
                for file in files {
                    let css = std::fs::read_to_string(format!("web/fonts/{}.css", f.id)).unwrap();
                    assert!(html.contains(file) && css.contains(file), "{uri} {file}");
                }
            }
        }
        // Switching back yields the original page, byte for byte.
        let body = json!({"app": "system", "screens": screens_default()});
        request(&app.router, Method::POST, URI, Some(body)).await;
        assert_eq!(page(&app, "/home").await, home);
        assert_eq!(page(&app, "/").await, wall);
    }

    /// An explicitly chosen Alexandria (a former default) is kept; the current default only
    /// applies where nothing is stored.
    #[tokio::test]
    async fn stored_choice_survives_a_new_default() {
        let app = TestApp::new();
        assert!(page(&app, "/home").await.contains("/fonts/system.css"));
        db::kv_set(&app.state.db, KV_APP, "alexandria");
        let (_, v) = request(&app.router, Method::GET, URI, None).await;
        assert_eq!(
            v,
            json!({"app": "alexandria", "screens": screens_default(), "rleud": screens_default() == RLEUD})
        );
        let home = page(&app, "/home").await;
        assert!(home.contains("/fonts/alexandria.css") && !home.contains("pui-"));
    }

    #[tokio::test]
    async fn rejects_unknown_fonts() {
        let app = TestApp::new();
        for body in [
            json!({"app": "../x"}),
            json!({"app": "rleud"}),
            json!({"screens": "system"}),
            json!({"screens": "Rubik"}),
            json!({"font": "rubik"}),
        ] {
            let (st, _) = request(&app.router, Method::POST, URI, Some(body.clone())).await;
            assert!(st.is_client_error(), "{body}");
        }
        request(
            &app.router,
            Method::POST,
            URI,
            Some(json!({"screens": "rubik"})),
        )
        .await;
        db::kv_set(&app.state.db, KV_APP, "no-such-font");
        let (_, v) = request(&app.router, Method::GET, URI, None).await;
        assert_eq!(
            v,
            json!({"app": "system", "screens": "rubik", "rleud": screens_default() == RLEUD})
        );
    }
}
