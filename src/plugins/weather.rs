//! Weather for the wall displays: PiDash fetches the data once a minute, caches it and serves it at
//! `/api/weather`. No display needs internet access of its own, and external requests stay minimal.
//!
//! Source: Open-Meteo with the MeteoSwiss model (meteoswiss_icon_seamless); it only covers Central
//! Europe, elsewhere Open-Meteo picks the model. Air quality separately (European AQI, CAMS).

use std::sync::Arc;
use std::time::Duration;

use axum::{routing::get, Json, Router};
use parking_lot::RwLock;
use serde_json::{json, Value};

use super::{Plugin, Task};
use crate::backoff::Backoff;
use crate::bus::LiveEvent;
use crate::process::curl_json;
use crate::AppState;

/// Interval after a successful fetch. That makes 2 requests per minute; Open-Meteo allows 10,000 a
/// day.
const REFRESH_SECS: u64 = 60;
/// First retry delay after a failure. Right after a reboot, network and DNS are often not ready yet;
/// 20 s bridges that.
const RETRY_MIN_SECS: u64 = 20;
/// Maximum age of the last good state during an outage. After that it is discarded, `/api/weather`
/// reports `ok:false` and the display shows "–" instead of an outdated temperature. Shorter dropouts
/// stay invisible.
const MAX_AGE: Duration = Duration::from_secs(3600);

/// Is the last good state too old? `None` = never fetched successfully.
fn stale(age: Option<Duration>) -> bool {
    age.is_some_and(|a| a > MAX_AGE)
}

/// The last good state.
#[derive(Default)]
pub(crate) struct Weather {
    now: RwLock<Option<Value>>,
}

impl Weather {
    /// `{"ok":false}` while there is no data yet.
    fn answer(&self) -> Value {
        let now = self.now.read().clone();
        now.unwrap_or_else(|| json!({ "ok": false }))
    }
}

impl Plugin for Weather {
    fn id(&self) -> &'static str {
        "weather"
    }

    fn routes(self: Arc<Self>, _state: &Arc<AppState>) -> Router<Arc<AppState>> {
        let answer = move || async move { Json(self.answer()) };
        Router::new().route("/api/weather", get(answer))
    }

    fn tasks(self: Arc<Self>, state: &Arc<AppState>) -> Vec<Task> {
        let state = state.clone();
        vec![Task::new("weather", move || {
            run(self.clone(), state.clone())
        })]
    }
}

async fn run(me: Arc<Weather>, state: Arc<AppState>) {
    // Exponential backoff while fetching keeps failing: 20 -> 40 -> ... up to REFRESH_SECS. After a
    // boot, weather is back within 20 s, but a lasting outage does not hit the source with a request
    // every 20 s.
    let mut backoff = Backoff::new(
        Duration::from_secs(RETRY_MIN_SECS),
        Duration::from_secs(REFRESH_SECS),
    );
    let mut last_ok: Option<tokio::time::Instant> = None;
    loop {
        let (lat, lon, placed) = {
            let s = state.settings.read();
            (s.latitude, s.longitude, s.has_place())
        };
        // New device without a place: no weather for 0/0.
        if !placed {
            tokio::time::sleep(Duration::from_secs(RETRY_MIN_SECS)).await;
            continue;
        }
        let ok = match fetch(lat, lon).await {
            Some(v) => {
                let old = me.now.write().replace(v.clone());
                if old.as_ref() != Some(&v) {
                    state.infra.live.publish(LiveEvent::Refreshed("weather"));
                }
                last_ok = Some(tokio::time::Instant::now());
                true
            }
            None => {
                if stale(last_ok.map(|t| t.elapsed())) {
                    tracing::warn!("weather: last state older than 1 h, discarded");
                    *me.now.write() = None;
                    last_ok = None;
                }
                false
            }
        };
        let wait = if ok {
            backoff.reset();
            Duration::from_secs(REFRESH_SECS)
        } else {
            backoff.next_delay()
        };
        tokio::time::sleep(wait).await;
    }
}

async fn fetch(lat: f64, lon: f64) -> Option<Value> {
    let fc_url = format!(
        "https://api.open-meteo.com/v1/forecast?latitude={lat}&longitude={lon}&timezone=auto\
         &current=temperature_2m,relative_humidity_2m,apparent_temperature,precipitation,weather_code,wind_speed_10m\
         &daily=temperature_2m_max,temperature_2m_min,precipitation_sum,sunrise,sunset"
    );
    let aq_url = format!(
        "https://air-quality-api.open-meteo.com/v1/air-quality?latitude={lat}&longitude={lon}&current=european_aqi"
    );

    let swiss = curl_json(&[&format!("{fc_url}&models=meteoswiss_icon_seamless")]).await;
    let fc = match swiss.filter(covered) {
        Some(fc) => fc,
        None => curl_json(&[&fc_url]).await?,
    };
    let aq = curl_json(&[&aq_url]).await;
    build_weather(&fc, aq.as_ref())
}

/// Does the model know the weather there? Outside its area there is an error or no values.
fn covered(fc: &Value) -> bool {
    fc["current"]["temperature_2m"].is_number()
}

/// Builds the JSON for the displays from the two Open-Meteo responses. `None` if the forecast lacks
/// `current`/`daily` (e.g. an API error object); missing single values become `null` (the display
/// hides them). Air quality is optional.
fn build_weather(fc: &Value, aq: Option<&Value>) -> Option<Value> {
    let cur = fc.get("current")?;
    let daily = fc.get("daily")?;
    let g = |o: &Value, k: &str| o.get(k).cloned().unwrap_or(Value::Null);
    let first = |o: &Value, k: &str| {
        o.get(k)
            .and_then(|a| a.get(0))
            .cloned()
            .unwrap_or(Value::Null)
    };
    let aqi = aq
        .and_then(|a| a.get("current"))
        .map(|c| g(c, "european_aqi"))
        .unwrap_or(Value::Null);

    Some(json!({
        "ok": true,
        "temp": g(cur, "temperature_2m"),
        "feels": g(cur, "apparent_temperature"),
        "humidity": g(cur, "relative_humidity_2m"),
        "precip": first(daily, "precipitation_sum"),
        "wind": g(cur, "wind_speed_10m"),
        "code": g(cur, "weather_code"),
        "tmax": first(daily, "temperature_2m_max"),
        "tmin": first(daily, "temperature_2m_min"),
        "sunrise": first(daily, "sunrise"),
        "sunset": first(daily, "sunset"),
        "aqi": aqi,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn forecast() -> Value {
        json!({
            "current": {
                "temperature_2m": 11.5, "apparent_temperature": 9.8,
                "relative_humidity_2m": 72, "wind_speed_10m": 14.0,
                "weather_code": 3, "precipitation": 0.0
            },
            "daily": {
                "precipitation_sum": [1.2, 0.0], "temperature_2m_max": [14.0, 13.0],
                "temperature_2m_min": [6.0, 5.0],
                "sunrise": ["2026-11-11T07:13"], "sunset": ["2026-11-11T16:55"]
            }
        })
    }

    #[test]
    fn old_state_only_counts_as_stale_after_an_hour() {
        assert!(!stale(None));
        assert!(!stale(Some(Duration::from_secs(1200))));
        assert!(!stale(Some(MAX_AGE)));
        assert!(stale(Some(MAX_AGE + Duration::from_secs(1))));
    }

    #[test]
    fn build_weather_maps_fields_and_takes_the_first_daily_value() {
        let aq = json!({"current": {"european_aqi": 21}});
        let w = build_weather(&forecast(), Some(&aq)).expect("complete");
        assert_eq!(w["ok"], true);
        assert_eq!(w["temp"], 11.5);
        assert_eq!(w["feels"], 9.8);
        assert_eq!(w["humidity"], 72);
        assert_eq!(w["wind"], 14.0);
        assert_eq!(w["code"], 3);
        assert_eq!(w["precip"], 1.2);
        assert_eq!(w["tmax"], 14.0);
        assert_eq!(w["tmin"], 6.0);
        assert_eq!(w["sunrise"], "2026-11-11T07:13");
        assert_eq!(w["sunset"], "2026-11-11T16:55");
        assert_eq!(w["aqi"], 21);
    }

    #[test]
    fn build_weather_without_air_quality_is_still_valid() {
        let w = build_weather(&forecast(), None).expect("AQI is optional");
        assert_eq!(w["aqi"], Value::Null);
        // The same for an AQI response without `current` (API error object).
        let w = build_weather(&forecast(), Some(&json!({"error": true}))).unwrap();
        assert_eq!(w["aqi"], Value::Null);
    }

    #[test]
    fn outside_its_area_the_swiss_model_does_not_count() {
        assert!(covered(&forecast()));
        let mut empty = forecast();
        empty["current"]["temperature_2m"] = Value::Null;
        assert!(!covered(&empty));
        assert!(!covered(&json!({"error": true, "reason": "x"})));
    }

    #[test]
    fn build_weather_rejects_error_object() {
        // Open-Meteo error: {"error":true,"reason":"…"} -> no `current`.
        assert!(build_weather(&json!({"error": true, "reason": "x"}), None).is_none());
        // The same for `current` without `daily` (do not overwrite the cache with half a result).
        assert!(build_weather(&json!({"current": {}}), None).is_none());
    }

    #[test]
    fn build_weather_turns_missing_values_into_null() {
        let fc = json!({"current": {}, "daily": {}});
        let w = build_weather(&fc, None).unwrap();
        assert_eq!(w["temp"], Value::Null);
        assert_eq!(w["tmax"], Value::Null);
        assert_eq!(w["ok"], true);
    }

    #[test]
    fn no_data_yet_is_not_an_error() {
        let w = Weather::default();
        assert_eq!(w.answer(), json!({ "ok": false }));
        *w.now.write() = Some(json!({ "ok": true, "temp": 3 }));
        assert_eq!(w.answer()["temp"], 3);
    }
}
