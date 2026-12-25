//! Read-only endpoints for the dashboard and browsers: audio schedule, server time and the
//! search for places.

use std::sync::Arc;

use axum::{
    extract::{Query, State},
    http::{header, HeaderMap},
    response::IntoResponse,
    Json,
};

use crate::error::AppError;
use crate::{coordinates, i18n, places, AppState};

/// Audio schedule for the browsers: server time, ambient file and the announcements
/// (epoch and file), which the clients play in sync.
pub(super) async fn api_audio(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let s = { state.settings.read().clone() };
    let now = chrono::Utc::now().timestamp();
    let mut evs = state.plugins.announcements(&s, chrono::Utc::now());
    if let Some(te) = state.test_event.read().clone() {
        if te.epoch + 600 > now {
            evs.push(te); // a test is a regular event
        }
    }
    let events: Vec<_> = evs
        .into_iter()
        .map(|e| AudioEventDto {
            epoch: e.epoch,
            file: e.file,
            label: e.label,
        })
        .collect();
    Json(AudioPlanDto {
        ambient: "ambient.mp3",
        events,
        native_audio: s.native_audio,
        server_epoch: chrono::Utc::now().timestamp(),
    })
}

/// An announcement in the audio schedule (fields in alphabetical order).
#[derive(serde::Serialize)]
struct AudioEventDto {
    epoch: i64,
    file: &'static str,
    label: String,
}

/// Audio schedule (fields in alphabetical order).
#[derive(serde::Serialize)]
struct AudioPlanDto {
    ambient: &'static str,
    events: Vec<AudioEventDto>,
    /// true -> the dashboard does NOT load the Snapweb iframe, because the sound comes from the
    /// native snapclient. See Settings.native_audio.
    native_audio: bool,
    server_epoch: i64,
}

/// Server time in ms since the epoch, for the NTP-like clock sync of the browsers. Kept minimal
/// so that the round trip can be measured precisely.
#[derive(serde::Serialize)]
struct TimeDto {
    t: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    timezone: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    video: Option<bool>,
}

#[derive(serde::Deserialize)]
pub(super) struct TimeQuery {
    /// Also name the time zone of the place.
    #[serde(default)]
    zone: bool,
    /// Also say whether this device has a background video for the wall, which runs by this
    /// clock. The wall asks once, so that it never asks for a file that is not there.
    #[serde(default)]
    video: bool,
}

/// The background video of the wall, if someone put one into the media folder.
const BACKGROUND: &str = "bg.mp4";

fn has_background(media: &std::path::Path) -> bool {
    media.join(BACKGROUND).is_file()
}

pub(super) async fn api_time(
    State(state): State<Arc<AppState>>,
    Query(q): Query<TimeQuery>,
) -> impl IntoResponse {
    Json(TimeDto {
        t: chrono::Utc::now().timestamp_millis(),
        timezone: q.zone.then(|| state.settings.read().timezone.clone()),
        video: q.video.then(|| has_background(&crate::audio::media_dir())),
    })
}

#[derive(serde::Deserialize)]
pub(super) struct GeocodeQuery {
    q: String,
    /// Time zone of the browser: places in its country come first.
    zone: Option<String>,
}

/// Place search (Open-Meteo, fetched by the server); also accepts coordinates.
pub(super) async fn api_geocode(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<GeocodeQuery>,
) -> Result<impl IntoResponse, AppError> {
    let name = q.q.trim();
    if !(2..=100).contains(&name.chars().count()) {
        return Err(AppError::BadRequest(
            "Enter 2 to 100 characters to search for a place.".into(),
        ));
    }
    let accept = headers.get(header::ACCEPT_LANGUAGE);
    let accept = accept.and_then(|v| v.to_str().ok());
    let found = match coordinates::parse(name) {
        Some((latitude, longitude)) => places::at(latitude, longitude).await,
        None => {
            let app = i18n::language(&state.settings.read().language, &headers);
            let zone = q
                .zone
                .unwrap_or_else(|| state.settings.read().timezone.clone());
            let home = places::country::of_zone(&zone);
            places::geocode(name, &places::languages(app, accept), home).await
        }
    };
    let away =
        "PiDash cannot search for places right now. Check that it has internet, then try again.";
    Ok(Json(
        found.ok_or_else(|| AppError::Unavailable(away.into()))?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The wall learns whether there is a background video without asking for the file. The
    /// answer for the clocks stays as small as it was.
    #[tokio::test]
    async fn the_time_says_on_request_whether_there_is_a_background_video() {
        use crate::test_support::{request, TestApp};
        use axum::http::Method;
        let media = tempfile::tempdir().unwrap();
        assert!(!has_background(media.path()));
        std::fs::write(media.path().join("ambient.mp3"), "x").unwrap();
        assert!(!has_background(media.path()), "another file is no video");
        std::fs::write(media.path().join(BACKGROUND), "x").unwrap();
        assert!(has_background(media.path()));

        let app = TestApp::new();
        let (_, plain) = request(&app.router, Method::GET, "/api/time", None).await;
        let fields: Vec<_> = plain.as_object().unwrap().keys().collect();
        assert_eq!(fields, ["t"]);
        let (_, asked) = request(&app.router, Method::GET, "/api/time?video=true", None).await;
        let there = has_background(&crate::audio::media_dir());
        assert_eq!(asked["video"], json!(there));
        assert!(asked["t"].is_i64() && asked.get("timezone").is_none());
    }

    /// Invalid input never reaches the network.
    #[tokio::test]
    async fn place_search_validates_input() {
        use crate::test_support::{request, TestApp};
        use axum::http::{Method, StatusCode};
        let app = TestApp::new();
        let long = format!("/api/v1/geocode?q={}", "x".repeat(101));
        for uri in ["/api/v1/geocode?q=%20a%20", "/api/v1/geocode?q=", &long] {
            let (s, _) = request(&app.router, Method::GET, uri, None).await;
            assert_eq!(s, StatusCode::BAD_REQUEST, "{uri}");
        }
    }

    #[test]
    fn audio_plan_dto_json_is_stable() {
        assert_eq!(
            serde_json::to_string(&AudioPlanDto {
                ambient: "ambient.mp3",
                events: vec![AudioEventDto {
                    epoch: 1_700_000_000,
                    file: "adhan.mp3",
                    label: "Dhuhr".into(),
                }],
                native_audio: true,
                server_epoch: 1_700_000_123,
            })
            .unwrap(),
            serde_json::to_string(&json!({
                "server_epoch": 1_700_000_123_i64,
                "ambient": "ambient.mp3",
                "native_audio": true,
                "events": [
                    { "epoch": 1_700_000_000_i64, "file": "adhan.mp3", "label": "Dhuhr" },
                ],
            }))
            .unwrap(),
        );
    }

    #[test]
    fn time_dto_json_is_stable() {
        assert_eq!(
            serde_json::to_string(&TimeDto {
                t: 1_700_000_123_456,
                timezone: None,
                video: None,
            })
            .unwrap(),
            serde_json::to_string(&json!({ "t": 1_700_000_123_456_i64 })).unwrap(),
        );
    }
}
