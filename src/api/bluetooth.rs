//! `/api/v1/bluetooth`: connect a Bluetooth speaker, prove it with a test sound, remove it
//! ([`crate::bluetooth`]).

use std::sync::Arc;

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::Json;
use serde::Deserialize;

use super::shared::{declared_actor, ActorParam, JsonBody};
use crate::audio::mac;
use crate::bluetooth::{Now, Refused, Surroundings, SEARCH};
use crate::error::AppError;
use crate::output::Output;
use crate::sound_check::{self, Sound};
use crate::{db, setup, AppState};

/// Seconds before a call to prayer in which the sound is left alone: connecting starts the audio
/// chain again, and the speaker needs a moment to come back. A connection asks once more right before that,
/// and what follows takes less.
const MARGIN: i64 = 90;
// A search costs the radio that also plays the call to prayer, so it is over by then.
const _: () = assert!(SEARCH.as_secs() < MARGIN as u64);

pub(super) fn router() -> axum::Router<Arc<AppState>> {
    use axum::routing::{get, post};
    axum::Router::new()
        .route("/api/v1/bluetooth", get(now))
        .route("/api/v1/bluetooth/search", post(search).delete(leave))
        .route("/api/v1/bluetooth/speaker", post(connect).delete(remove))
        .route("/api/v1/bluetooth/test", post(test_sound))
}

impl From<Refused> for AppError {
    fn from(why: Refused) -> Self {
        match why {
            Refused::Connecting => AppError::Conflict(
                "A speaker is being connected or removed. Please wait a moment.".into(),
            ),
            Refused::ByHand => AppError::Conflict(
                "The speaker is set in a file on the device and can only be changed there.".into(),
            ),
            Refused::NotFound => {
                AppError::NotFound("This speaker was not found. Please search again.".into())
            }
            Refused::NotSaved => {
                AppError::Unavailable("The change could not be saved. Please try again.".into())
            }
        }
    }
}

impl Surroundings for AppState {
    fn busy(&self) -> bool {
        quiet(self).is_err()
    }
    fn also_plays(&self, address: &str) -> bool {
        self.plugins.use_speaker(self, address)
    }
    fn output(&self) -> &dyn Output {
        self.output.as_ref()
    }
}

/// The page asks every second while it is open, which also keeps the search running.
async fn now(State(state): State<Arc<AppState>>) -> Json<Now> {
    Json(state.infra.bluetooth.now(state.as_ref()).await)
}

async fn search(State(state): State<Arc<AppState>>) -> Result<StatusCode, AppError> {
    quiet(&state)?;
    state.infra.bluetooth.search()?;
    Ok(StatusCode::NO_CONTENT)
}

async fn leave(State(state): State<Arc<AppState>>) -> StatusCode {
    state.infra.bluetooth.leave();
    StatusCode::NO_CONTENT
}

#[derive(Deserialize)]
struct Choice {
    address: String,
}

/// Only starts it: a speaker may take a minute. The page follows with GET.
async fn connect(
    State(state): State<Arc<AppState>>,
    Query(q): Query<ActorParam>,
    JsonBody(choice): JsonBody<Choice>,
) -> Result<StatusCode, AppError> {
    let address =
        mac(&choice.address).ok_or(AppError::BadRequest("Not a Bluetooth address".into()))?;
    quiet(&state)?;
    let own = state.clone();
    let ended = move |ok: bool| log(&own, &q, "add", if ok { "ok" } else { "failed" });
    let bluetooth = &state.infra.bluetooth;
    bluetooth.connect(&address, state.clone(), ended)?;
    Ok(StatusCode::ACCEPTED)
}

async fn remove(
    State(state): State<Arc<AppState>>,
    Query(q): Query<ActorParam>,
) -> Result<StatusCode, AppError> {
    quiet(&state)?;
    let own = state.clone();
    // On its own, so that a page that is closed meanwhile does not leave half of it.
    let done = tokio::spawn(async move { own.infra.bluetooth.remove(own.as_ref()).await }).await;
    done.unwrap_or(Err(Refused::NotSaved))?;
    // Otherwise PiDash would go on missing it.
    setup::update(&state.db, |s| s.speaker = false);
    log(&state, &q, "remove", "ok");
    Ok(StatusCode::NO_CONTENT)
}

/// Plays the test sound and says why it may not be heard.
async fn test_sound(State(state): State<Arc<AppState>>) -> Result<Json<Sound>, AppError> {
    quiet(&state)?;
    state.audio.chime();
    Ok(Json(sound_check::of_chime(&state).await))
}

/// Refuses while the call to prayer plays or is about to.
fn quiet(state: &AppState) -> Result<(), AppError> {
    match state.plugins.busy_until(state, MARGIN) {
        Some(why) => Err(AppError::Conflict(why)),
        None => Ok(()),
    }
}

fn log(state: &AppState, q: &ActorParam, action: &str, result: &str) {
    let actor = declared_actor(q);
    let what = Some("speaker");
    db::log_event(
        &state.db,
        actor,
        "settings",
        action,
        what,
        Some(result),
        "intern",
    );
}

#[cfg(test)]
mod tests {
    use crate::test_support::{far_from_busy, request, TestApp};
    use axum::http::{Method, StatusCode};
    use serde_json::json;

    const SEARCH: &str = "/api/v1/bluetooth/search";
    const SPEAKER: &str = "/api/v1/bluetooth/speaker";
    const TEST: &str = "/api/v1/bluetooth/test";

    /// The machine of the tests counts as one without Bluetooth.
    #[tokio::test]
    async fn without_bluetooth_the_page_is_told_so() {
        let app = TestApp::new();
        far_from_busy(&app.state);
        let now = || request(&app.router, Method::GET, "/api/v1/bluetooth", None);
        let mut want = json!({"by_hand": false, "error": null, "found": [], "other": null,
                              "speaker": null, "state": "idle"});
        assert_eq!(now().await, (StatusCode::OK, want.clone()));
        let (s, _) = request(&app.router, Method::POST, SEARCH, None).await;
        assert_eq!(s, StatusCode::NO_CONTENT);
        while now().await.1["state"] == "searching" {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        want["state"] = json!("failed");
        want["error"] = json!("no_bluetooth");
        assert_eq!(now().await.1, want);
        let (s, _) = request(&app.router, Method::DELETE, SEARCH, None).await;
        assert_eq!(s, StatusCode::NO_CONTENT);
        assert_eq!(now().await.1["state"], "idle");
        let (s, _) = request(&app.router, Method::DELETE, SPEAKER, None).await;
        assert_eq!(s, StatusCode::NO_CONTENT, "there is none");
    }

    /// The address ends up in commands and in a file of root.
    #[tokio::test]
    async fn only_a_found_address_gets_through() {
        let app = TestApp::new();
        far_from_busy(&app.state);
        for (address, want) in [
            ("AA:BB:CC:DD:EE:FF; reboot", StatusCode::BAD_REQUEST),
            ("AA:BB:CC:DD:EE:FF\n", StatusCode::BAD_REQUEST),
            ("--help", StatusCode::BAD_REQUEST),
            ("", StatusCode::BAD_REQUEST),
            ("AA:BB:CC:DD:EE:FF", StatusCode::NOT_FOUND),
        ] {
            let body = Some(json!({"address": address}));
            let (s, _) = request(&app.router, Method::POST, SPEAKER, body).await;
            assert_eq!(s, want, "{address:?}");
        }
    }

    #[tokio::test]
    async fn the_test_sound_is_played_and_explained() {
        let app = TestApp::new();
        far_from_busy(&app.state);
        let (s, b) = request(&app.router, Method::POST, TEST, None).await;
        assert_eq!(s, StatusCode::OK);
        assert!(b["causes"].is_array() && b["speakers"].is_array(), "{b}");
    }

    /// Nothing here may cut into the call to prayer.
    #[tokio::test]
    async fn the_call_to_prayer_comes_first() {
        let app = TestApp::new();
        far_from_busy(&app.state);
        app.state.now_playing.write().event = Some("fajr".into());
        let body = || Some(json!({"address": "AA:BB:CC:DD:EE:FF"}));
        for (method, path) in [
            (Method::POST, SEARCH),
            (Method::POST, SPEAKER),
            (Method::DELETE, SPEAKER),
            (Method::POST, TEST),
        ] {
            let (s, _) = request(&app.router, method, path, body()).await;
            assert_eq!(s, StatusCode::CONFLICT, "{path}");
        }
    }

    /// Whoever removes the speaker does not want to be told that it is missing.
    #[tokio::test]
    async fn a_removed_speaker_is_not_missed() {
        let app = TestApp::new();
        far_from_busy(&app.state);
        let db = &app.state.db;
        crate::setup::update(db, |s| (s.speaker, s.desk) = (true, true));
        let (s, _) = request(&app.router, Method::DELETE, SPEAKER, None).await;
        assert_eq!(s, StatusCode::NO_CONTENT);
        let left = crate::setup::get(db);
        assert_eq!((left.speaker, left.desk), (false, true));
    }

    /// The history says what happened, not what was tried.
    #[tokio::test]
    async fn a_connection_is_logged_with_its_result() {
        let app = TestApp::new();
        let q = || crate::api::shared::ActorParam {
            actor: Some("manual".into()),
        };
        super::log(&app.state, &q(), "add", "failed");
        let (_, b) = request(&app.router, Method::GET, "/api/v1/events", None).await;
        let last = &b[0];
        assert_eq!(
            (&last["action"], &last["result"]),
            (&json!("add"), &json!("failed")),
            "{b}"
        );
    }

    /// Also while a connection is being made ([`crate::bluetooth`] asks through this).
    #[tokio::test]
    async fn a_connection_knows_what_is_due() {
        use crate::bluetooth::Surroundings;
        let app = TestApp::new();
        far_from_busy(&app.state);
        assert!(!app.state.busy());
        app.state.now_playing.write().event = Some("fajr".into());
        assert!(app.state.busy());
        assert!(!app.state.also_plays("AA:BB:CC:DD:EE:FF"));
    }
}
