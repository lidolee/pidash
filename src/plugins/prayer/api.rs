//! The routes of the prayer times: today's overview, the test, and for the wizard and the settings
//! the calculations, the times of a place before saving it and the check why there is no sound.

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::schedule::{self, today_view};
use super::times::{self, NoTimes};
use crate::announce::Announcement;
use crate::calculation::{self, METHODS};
use crate::clock_trust::ClockState;
use crate::config::Settings;
use crate::error::AppError;
use crate::{sound_check, AppState};

pub(super) fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/today", get(today))
        .route("/api/v1/start/methods", get(methods))
        .route("/api/v1/start/sound", get(sound))
        .route("/api/v1/start/times", get(times_of_place))
        .route("/api/test/{event}", post(test_call))
}

fn fmt(t: DateTime<chrono_tz::Tz>) -> String {
    t.format("%H:%M").to_string()
}

/// Prayer times in today's overview (fields in alphabetical order).
#[derive(Serialize)]
struct TodayTimes {
    asr: String,
    dhuhr: String,
    fajr: String,
    isha: String,
    maghrib: String,
    sunrise: String,
}

impl TodayTimes {
    /// Placeholders for days without computable times.
    fn unavailable() -> Self {
        let p = || "--:--".to_string();
        Self {
            asr: p(),
            dhuhr: p(),
            fajr: p(),
            isha: p(),
            maghrib: p(),
            sunrise: p(),
        }
    }
}

/// Today's overview (fields in alphabetical order). `next` is an object (label/time/epoch) or
/// `null`.
#[derive(Serialize)]
struct TodayDto {
    date: String,
    latitude: f64,
    longitude: f64,
    next: serde_json::Value,
    server_epoch: i64,
    synced: bool,
    times: TodayTimes,
    timezone: String,
    weekday: String,
}

async fn today(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let s = { state.settings.read().clone() };
    let v = today_view(&s);

    let next = match (v.next_label, v.next_time) {
        (Some(label), Some(time)) => json!({
            "label": label,
            "time": fmt(time),
            "epoch": time.timestamp(),
        }),
        _ => serde_json::Value::Null,
    };

    Json(TodayDto {
        date: v.date.format("%Y-%m-%d").to_string(),
        latitude: s.latitude,
        longitude: s.longitude,
        next,
        server_epoch: Utc::now().timestamp(),
        synced: v.synced,
        times: match v.times {
            Some(t) => TodayTimes {
                asr: fmt(t.asr),
                dhuhr: fmt(t.dhuhr),
                fajr: fmt(t.fajr),
                isha: fmt(t.isha),
                maghrib: fmt(t.maghrib),
                sunrise: fmt(t.sunrise),
            },
            // Polar day or night: no computable times, so use placeholders and keep the shape.
            None => TodayTimes::unavailable(),
        },
        timezone: s.timezone,
        weekday: v.date.format("%A").to_string(),
    })
}

/// How long before a call no test may start: it would play over the beginning of the call.
const TEST_MARGIN: i64 = 10 * 60;

/// What a test is answered while the time of day is not known: the engine plays nothing then.
const NO_CLOCK: &str = "The correct time is not known, so no call to prayer will be played.";

/// Why no test can play at `now`. A running test does not count, the new one replaces it. Without a
/// trustworthy clock the engine plays no announcement, a test included.
fn test_refused(state: &AppState, now: DateTime<Utc>, clock: ClockState) -> Option<String> {
    let playing = {
        let np = state.now_playing.read();
        np.announcing() && !np.event_test
    };
    if playing {
        return Some(schedule::PLAYING.into());
    }
    if !clock.plays() {
        return Some(NO_CLOCK.into());
    }
    let s = state.settings.read().clone();
    let soon = now.timestamp()..=now.timestamp() + TEST_MARGIN;
    let next = schedule::audio_events_at(&s, now)
        .into_iter()
        .find(|e| soon.contains(&e.epoch))?;
    let time = fmt(DateTime::from_timestamp(next.epoch, 0)?.with_timezone(&s.tz()));
    let prayer = next.label;
    Some(format!(
        "{prayer} is announced at {time}. Please test the sound after that."
    ))
}

async fn test_call(
    State(state): State<Arc<AppState>>,
    Path(event): Path<String>,
) -> Result<impl IntoResponse, AppError> {
    match event_file(&event) {
        Some(file) => {
            if let Some(why) = test_refused(&state, Utc::now(), (state.infra.clock)()) {
                return Err(AppError::Conflict(why));
            }
            // A short lead is enough for the engine to pick up the event: Snapcast keeps all
            // clients in sync by itself.
            const LEAD: i64 = 3;
            *state.test_event.write() = Some(Announcement {
                epoch: Utc::now().timestamp() + LEAD,
                file,
                label: event.clone(),
                then: None,
            });
            Ok((
                StatusCode::OK,
                format!("Test adhan {file} in {LEAD}s – in sync on Bluetooth and in all browsers"),
            ))
        }
        None => Err(AppError::NotFound("unknown event".into())),
    }
}

fn event_file(name: &str) -> Option<&'static str> {
    match name {
        "fajr" => Some("adhan_fajr.mp3"),
        "dhuhr" | "asr" | "maghrib" | "isha" => Some("adhan.mp3"),
        "friday_morning" => Some("friday_morning.mp3"),
        // Salawat as a test track of its own; the same file plays 5 s after each daily adhan.
        "salawat" => Some("salawat.mp3"),
        _ => None,
    }
}

#[derive(Serialize)]
struct Choice {
    key: &'static str,
    fajr_angle: f64,
    isha_angle: f64,
    isha_minutes: i32,
    /// Minutes that the settings get with this choice.
    corrections: [i64; 6],
}

/// The choices: PiDash's own calculation first, then the table.
async fn methods() -> Json<Vec<Choice>> {
    let ours = Settings::default();
    let first = Choice {
        key: calculation::PIDASH,
        fajr_angle: ours.fajr_angle,
        isha_angle: ours.isha_angle,
        isha_minutes: 0,
        corrections: ours.corrections(),
    };
    let rest = METHODS.iter().map(|m| Choice {
        key: m.key,
        fajr_angle: m.fajr_angle,
        isha_angle: m.isha_angle,
        isha_minutes: m.isha_minutes,
        corrections: [0; 6],
    });
    Json([first].into_iter().chain(rest).collect())
}

#[derive(Deserialize)]
struct TimesQuery {
    latitude: f64,
    longitude: f64,
    timezone: String,
    /// Empty = as configured.
    #[serde(default)]
    calculation: String,
    /// Empty = that of the calculation.
    #[serde(default)]
    madhab: String,
    #[serde(default)]
    high_latitude: bool,
}

#[derive(Serialize)]
struct TimesDto {
    /// The calculation: `pidash`, one from `…/methods`, or empty (custom values).
    key: String,
    isha_minutes: i32,
    /// As stored in the settings; whoever adopts the calculation saves these values.
    settings: Values,
    /// Fajr, Dhuhr, Asr, Maghrib, Isha; `null` if there are no times today.
    times: Option<[String; 5]>,
    /// `nights`: in summer the signs for Fajr/Isha are missing. `sun`: there are days without
    /// sunrise or sunset.
    high: Option<&'static str>,
    /// What the sun does not do there at this time of year: `rise` or `set`.
    missing: Option<&'static str>,
}

#[derive(Serialize)]
struct Values {
    calculation: String,
    fajr_angle: f64,
    isha_angle: f64,
    madhab: String,
    adj_fajr: i64,
    adj_sunrise: i64,
    adj_dhuhr: i64,
    adj_asr: i64,
    adj_maghrib: i64,
    adj_isha: i64,
}

/// Today's times for a place, without saving anything. Custom corrections are included.
async fn times_of_place(
    State(state): State<Arc<AppState>>,
    Query(q): Query<TimesQuery>,
) -> Result<Json<TimesDto>, AppError> {
    let bad = |m: &str| AppError::BadRequest(m.into());
    let mut s = Settings {
        latitude: q.latitude,
        longitude: q.longitude,
        timezone: q.timezone,
        high_latitude: q.high_latitude,
        ..state.settings.read().clone()
    };
    if !q.calculation.is_empty() && !s.choose_method(&q.calculation) {
        return Err(bad("Unknown calculation"));
    }
    if !q.madhab.is_empty() {
        s.madhab = q.madhab;
    }
    let s = s
        .validate()
        .map_err(|e| AppError::BadRequest(e.to_string()))?
        .into_inner();
    let today = Utc::now().with_timezone(&s.tz()).date_naive();
    let real = Settings {
        high_latitude: false,
        ..s.clone()
    };
    let north = s.latitude.abs();
    let missing = times::times_of(today, &real)
        .err()
        .and_then(NoTimes::missing);
    let times_today = times::times_of(today, &s).ok();
    Ok(Json(TimesDto {
        key: s.method_key().to_string(),
        isha_minutes: calculation::method(&s.calculation).map_or(0, |m| m.isha_minutes),
        times: times_today.map(|c| [c.fajr, c.dhuhr, c.asr, c.maghrib, c.isha].map(fmt)),
        high: match north {
            n if n > times::POLAR => Some("sun"),
            n if n > times::HIGH => Some("nights"),
            _ => None,
        },
        missing,
        settings: Values {
            calculation: s.calculation,
            fajr_angle: s.fajr_angle,
            isha_angle: s.isha_angle,
            madhab: s.madhab,
            adj_fajr: s.adj_fajr,
            adj_sunrise: s.adj_sunrise,
            adj_dhuhr: s.adj_dhuhr,
            adj_asr: s.adj_asr,
            adj_maghrib: s.adj_maghrib,
            adj_isha: s.adj_isha,
        },
    }))
}

async fn sound(State(state): State<Arc<AppState>>) -> Json<sound_check::Sound> {
    Json(sound_check::run(&state, "adhan.mp3").await)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{request, TestApp};
    use axum::http::Method;
    use chrono::TimeDelta;

    async fn get(app: &TestApp, q: &str) -> (StatusCode, serde_json::Value) {
        let uri = format!("/api/v1/start/times?{q}");
        request(&app.router, Method::GET, &uri, None).await
    }

    fn new_device() -> TestApp {
        let app = TestApp::new();
        *app.state.settings.write() = Settings::for_new_device();
        app
    }

    /// Without a choice, the same calculation applies in every country: PiDash's own.
    #[tokio::test]
    async fn new_device_uses_the_pidash_calculation_in_every_country() {
        let app = new_device();
        let ours = serde_json::to_value(Settings::default()).unwrap();
        for place in [
            "latitude=47.3769&longitude=8.5417&timezone=Europe/Zurich",
            "latitude=41.01&longitude=28.98&timezone=Europe/Istanbul&country=TR",
            "latitude=-6.2&longitude=106.8&timezone=Asia/Jakarta&country=ID",
        ] {
            let (_, b) = get(&app, place).await;
            assert_eq!((&b["key"], &b["high"]), (&json!("pidash"), &json!(null)));
            assert_eq!(b["times"].as_array().unwrap().len(), 5);
            let values = b["settings"].as_object().unwrap();
            assert_eq!(values.len(), 10);
            for (k, v) in values {
                assert_eq!(v, &ours[k], "{k} in {place}");
            }
        }
        assert_eq!(*app.state.settings.read(), Settings::for_new_device());
    }

    #[tokio::test]
    async fn chosen_calculation_brings_its_own_minutes() {
        let app = new_device();
        let istanbul = "latitude=41.01&longitude=28.98&timezone=Europe/Istanbul";
        let (_, b) = get(&app, &format!("{istanbul}&calculation=turkey")).await;
        let set = &b["settings"];
        assert_eq!(
            (&b["key"], &set["fajr_angle"]),
            (&json!("turkey"), &json!(18.0))
        );
        assert_eq!(set["adj_dhuhr"], 0, "not corrected twice");
        let mut s = Settings::for_new_device();
        assert!(s.choose_method("turkey") && s.choose_method("pidash"));
        assert_eq!(s, Settings::for_new_device(), "and back");
        // Custom minutes are kept.
        app.state.settings.write().adj_asr = 7;
        let (_, b) = get(&app, &format!("{istanbul}&calculation=turkey")).await;
        let set = &b["settings"];
        assert_eq!((&set["adj_asr"], &set["adj_dhuhr"]), (&json!(7), &json!(3)));
        let (_, b) = get(&app, istanbul).await;
        assert_eq!(
            (&b["key"], &b["settings"]["adj_asr"]),
            (&json!(""), &json!(7))
        );

        let tromso = "latitude=69.65&longitude=18.96&timezone=Europe/Oslo&high_latitude=true";
        let (_, b) = get(&app, tromso).await;
        assert_eq!((b["times"].is_array(), &b["high"]), (true, &json!("sun")));
        for bad in ["calculation=x", "madhab=x"] {
            let (s, _) = get(&app, &format!("{istanbul}&{bad}")).await;
            assert_eq!(s, StatusCode::BAD_REQUEST, "{bad}");
        }
    }

    #[test]
    fn today_dto_json_is_stable() {
        let next = json!({ "label": "Dhuhr", "time": "12:30", "epoch": 1_700_000_000_i64 });
        assert_eq!(
            serde_json::to_string(&TodayDto {
                date: "2026-11-05".into(),
                latitude: 47.3769,
                longitude: 8.5417,
                next: next.clone(),
                server_epoch: 1_700_000_123,
                synced: true,
                times: TodayTimes {
                    asr: "15:00".into(),
                    dhuhr: "12:30".into(),
                    fajr: "06:00".into(),
                    isha: "19:30".into(),
                    maghrib: "18:00".into(),
                    sunrise: "07:15".into(),
                },
                timezone: "Europe/Zurich".into(),
                weekday: "Thursday".into(),
            })
            .unwrap(),
            serde_json::to_string(&json!({
                "date": "2026-11-05",
                "weekday": "Thursday",
                "timezone": "Europe/Zurich",
                "latitude": 47.3769,
                "longitude": 8.5417,
                "synced": true,
                "server_epoch": 1_700_000_123_i64,
                "times": {
                    "fajr": "06:00",
                    "sunrise": "07:15",
                    "dhuhr": "12:30",
                    "asr": "15:00",
                    "maghrib": "18:00",
                    "isha": "19:30",
                },
                "next": next,
            }))
            .unwrap(),
        );
    }

    #[tokio::test]
    async fn test_adhan_known_is_200_unknown_is_404() {
        let app = TestApp::new();
        // Without a place no call is near, whatever the time of this test.
        app.state.settings.write().latitude = 0.0;
        app.state.settings.write().longitude = 0.0;
        let (s, b) = request(&app.router, Method::POST, "/api/test/fajr", None).await;
        assert_eq!(s, StatusCode::OK);
        assert!(b.as_str().unwrap().contains("adhan_fajr.mp3"), "{b}");
        assert!(app.state.test_event.read().is_some());
        let (s, b) = request(&app.router, Method::POST, "/api/test/no-such-event", None).await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        assert_eq!(b["error"]["message"], "unknown event");
    }

    /// Without the time of day the engine plays nothing, so the route refuses and plans no test.
    #[tokio::test]
    async fn no_test_while_the_time_is_not_known() {
        let (mut state, _rx) = crate::test_support::test_state();
        let fresh = Arc::get_mut(&mut state).expect("fresh state, not shared yet");
        fresh.infra.clock = || ClockState::Untrusted;
        let router = crate::test_support::owner_router(&state);
        let (status, b) = request(&router, Method::POST, "/api/test/dhuhr", None).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(b["error"]["message"], NO_CLOCK);
        assert_eq!(b["error"]["code"], "clock_unknown", "{b}");
        assert!(state.test_event.read().is_none());
    }

    /// A test must not cover the beginning of a real call.
    #[tokio::test]
    async fn no_test_while_a_call_plays_or_is_near() {
        let app = TestApp::new();
        let s = app.state.settings.read().clone();
        let day = "2026-11-04".parse().unwrap();
        let dhuhr = times::times_of(day, &s).unwrap().dhuhr.with_timezone(&Utc);
        let with = |secs, clock| test_refused(&app.state, dhuhr + TimeDelta::seconds(secs), clock);
        let at = |secs| with(secs, ClockState::Trusted);
        assert_eq!(at(-TEST_MARGIN - 1), None);
        assert_eq!(at(1), None, "over or switched off");
        let why = at(-60).unwrap();
        assert!(why.starts_with("Dhuhr is announced at 12:"), "{why}");
        assert_eq!(crate::i18n::find(&why).unwrap()["code"], "test_near");
        // Without the time of day the engine stays silent: say so instead of "playing".
        for secs in [-60, 3600] {
            let why = with(secs, ClockState::Untrusted).unwrap();
            assert_eq!(crate::i18n::find(&why).unwrap()["code"], "clock_unknown");
        }

        app.state.now_playing.write().event = Some("Asr".into());
        let (status, _) = request(&app.router, Method::POST, "/api/test/isha", None).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert!(app.state.test_event.read().is_none());
        app.state.now_playing.write().event_test = true;
        assert_eq!(at(1), None, "a running test is replaced");
    }

    /// Between a call and its salawat nothing plays, but a test would cover the salawat.
    #[tokio::test]
    async fn no_test_between_a_call_and_its_salawat() {
        let app = TestApp::new();
        app.state.now_playing.write().event_next = Some(crate::announce::SALAWAT.into());
        let (status, b) = request(&app.router, Method::POST, "/api/test/isha", None).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(b["error"]["message"], schedule::PLAYING);
        assert!(app.state.test_event.read().is_none());
    }
}
