//! Ambient playback: transport, source selection and the global shuffle/loop state.

use std::sync::Arc;

use axum::{
    extract::{Query, State},
    http::StatusCode,
    response::IntoResponse,
    Json,
};

use super::extract::rebuild;
use super::ApiResult;
use crate::api::shared::{declared_actor, ActorParam, JsonBody};
use crate::db::{self};
use crate::error::AppError;
use crate::{audio, playback, AppState};

/// Id of the active ambient source if it is a playlist (not local or radio).
fn current_playlist_id(state: &AppState) -> Result<Option<String>, AppError> {
    let Some(src) = db::try_kv_get(&state.db, db::AMBIENT_SOURCE)? else {
        return Ok(None);
    };
    Ok(db::try_get_playlist(&state.db, &src)?.map(|_| src))
}

/// Applies shuffle/repeat to the GLOBAL playback state (kv and engine), i.e. to what the
/// player is doing right now. None = unchanged.
pub(super) fn apply_global_modes(
    state: &AppState,
    shuffle: Option<bool>,
    loop_on: Option<bool>,
) -> Result<(), AppError> {
    if let Some(s) = shuffle {
        db::try_kv_set_flag(&state.db, "ambient_shuffle", s)?;
        rebuild(state)?;
    }
    if let Some(l) = loop_on {
        db::try_kv_set_flag(&state.db, "ambient_loop", l)?;
        state.audio.ambient_loop(l);
    }
    Ok(())
}

// ------------------------------ Transport ------------------------------

/// Validates the seek target: finite and within 0..=24 h, in milliseconds.
fn seek_ms(position: Option<f64>) -> Option<u64> {
    let p = position?;
    if p.is_finite() && (0.0..=86_400.0).contains(&p) {
        Some((p * 1000.0).round() as u64)
    } else {
        None
    }
}

#[derive(serde::Deserialize)]
pub(super) struct TransportReq {
    action: String,
    /// Only for `seek`: target position in seconds.
    position: Option<f64>,
    /// Only for `loop`: the wanted state; toggles when missing.
    on: Option<bool>,
}

/// Transport for ambient playback; never affects the adhan.
/// - `play`/`pause`: resume/pause the sink.
/// - `next`: next track; `prev`: restart the current track.
/// - `stop`: same as pause, the next `play` resumes.
/// - `loop`: set repeat (`on`) or toggle it (kv `ambient_loop`, on by default).
pub(super) async fn api_transport(
    State(state): State<Arc<AppState>>,
    Query(ap): Query<ActorParam>,
    JsonBody(b): JsonBody<TransportReq>,
) -> ApiResult {
    match b.action.as_str() {
        "play" => state.audio.ambient_pause(false),
        "pause" => state.audio.ambient_pause(true),
        "next" => state.audio.ambient_skip(),
        "prev" => state.audio.ambient_prev(),
        "stop" => state.audio.ambient_stop(),
        "loop" => {
            let next = match b.on {
                Some(on) => on,
                None => !db::try_kv_flag(&state.db, "ambient_loop")?,
            };
            db::try_kv_set_flag(&state.db, "ambient_loop", next)?;
            state.audio.ambient_loop(next);
            // Remember it for the playlist that is playing.
            if let Some(id) = current_playlist_id(&state)? {
                db::try_set_playlist_modes(&state.db, &id, None, Some(next))?;
            }
            state.notify_playlists_changed("modes");
        }
        "seek" => match seek_ms(b.position) {
            Some(ms) => state.audio.ambient_seek(ms),
            None => {
                return Err(AppError::BadRequest(
                    "seek: position (seconds, 0–86400) required".into(),
                ))
            }
        },
        _ => {
            return Err(AppError::BadRequest(
                "action: play|pause|next|prev|stop|loop|seek".into(),
            ))
        }
    }
    db::log_event(
        &state.db,
        declared_actor(&ap),
        "audio",
        "transport",
        Some(&b.action),
        Some("ok"),
        "intern",
    );
    Ok((StatusCode::OK, "ok").into_response())
}

// ------------------------------ Ambient source ------------------------------

pub(super) async fn api_ambient_get(State(state): State<Arc<AppState>>) -> ApiResult {
    Ok(Json(AmbientStateDto {
        local: audio::local_file().is_file(),
        loop_enabled: db::try_kv_flag(&state.db, "ambient_loop")?,
        shuffle: db::try_kv_flag(&state.db, "ambient_shuffle")?,
        source: db::ambient_source(&state.db)?,
    })
    .into_response())
}

/// Current ambient source with its shuffle and loop flags (fields in alphabetical order).
#[derive(serde::Serialize)]
struct AmbientStateDto {
    /// Whether the file behind "Local ambient" exists; otherwise the UI does not offer it.
    local: bool,
    #[serde(rename = "loop")]
    loop_enabled: bool,
    shuffle: bool,
    source: String,
}

#[derive(serde::Deserialize)]
pub(super) struct AmbientReq {
    source: Option<String>,
    shuffle: Option<bool>,
}

pub(super) async fn api_ambient_set(
    State(state): State<Arc<AppState>>,
    Query(ap): Query<ActorParam>,
    JsonBody(b): JsonBody<AmbientReq>,
) -> ApiResult {
    let actor = declared_actor(&ap);
    if let Some(src) = b.source.as_deref() {
        playback::set_source(&state, src, actor)?;
    }
    if let Some(sh) = b.shuffle {
        db::try_kv_set_flag(&state.db, "ambient_shuffle", sh)?;
        // Remember it for the playlist that is playing.
        if let Some(id) = current_playlist_id(&state)? {
            db::try_set_playlist_modes(&state.db, &id, Some(sh), None)?;
        }
        db::log_event(
            &state.db,
            actor,
            "ambient",
            "shuffle",
            Some(if sh { "on" } else { "off" }),
            Some("ok"),
            "intern",
        );
    }
    rebuild(&state)?;
    // Choosing a source means playing it, even after pause or stop. Shuffle alone starts
    // nothing.
    if b.source.is_some() {
        state.audio.ambient_pause(false);
    }
    state.notify_playlists_changed("ambient");
    Ok((StatusCode::OK, "ok").into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ambient_state_dto_json_is_stable() {
        assert_eq!(
            serde_json::to_string(&AmbientStateDto {
                local: false,
                loop_enabled: true,
                shuffle: false,
                source: "local".into(),
            })
            .unwrap(),
            serde_json::to_string(
                &json!({ "local": false, "loop": true, "source": "local", "shuffle": false })
            )
            .unwrap(),
        );
    }

    #[tokio::test]
    async fn choosing_a_source_plays_after_stop_but_shuffle_alone_does_not() {
        use crate::test_support::{request, TestApp};
        let mut app = TestApp::new();
        for (body, plays) in [
            (json!({"source": "local"}), true),
            (json!({"source": "radio:srf1", "shuffle": true}), true),
            (json!({"shuffle": false}), false),
            (json!({"source": "no-such-source"}), false),
        ] {
            let uri = "/api/v1/ambient";
            request(
                &app.router,
                axum::http::Method::POST,
                uri,
                Some(body.clone()),
            )
            .await;
            let mut unpaused = false;
            while let Ok(c) = app.audio_rx.try_recv() {
                unpaused |= matches!(c, audio::AudioCmd::AmbientPause(false));
            }
            assert_eq!(unpaused, plays, "{body}");
        }
    }

    #[tokio::test]
    async fn loop_sets_the_wanted_state_or_toggles_without_one() {
        use crate::test_support::{request, TestApp};
        let app = TestApp::new();
        for (body, want) in [
            (json!({"action": "loop", "on": false}), false),
            (json!({"action": "loop", "on": false}), false),
            (json!({"action": "loop"}), true),
            (json!({"action": "loop", "on": true}), true),
        ] {
            let uri = "/api/v1/audio/transport";
            request(
                &app.router,
                axum::http::Method::POST,
                uri,
                Some(body.clone()),
            )
            .await;
            assert_eq!(
                db::try_kv_flag(&app.state.db, "ambient_loop").unwrap(),
                want,
                "{body}"
            );
        }
    }

    #[test]
    fn seek_ms_checks_bounds() {
        assert_eq!(seek_ms(Some(0.0)), Some(0));
        assert_eq!(seek_ms(Some(12.3456)), Some(12_346));
        assert_eq!(seek_ms(Some(86_400.0)), Some(86_400_000));
        assert_eq!(seek_ms(None), None);
        assert_eq!(seek_ms(Some(-1.0)), None);
        assert_eq!(seek_ms(Some(86_400.1)), None);
        assert_eq!(seek_ms(Some(f64::NAN)), None);
        assert_eq!(seek_ms(Some(f64::INFINITY)), None);
    }
}
