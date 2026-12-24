//! The current programme of a station ("Das Erste · Tagesschau").
//!
//! Source, according to <https://github.com/iptv-org/epg>: the programme service of blue TV
//! (`sites/tv.blue.ch`). Only the selected station is queried, the next few hours per request
//! (about 20 KB). Without this information or the network, only the station name is shown;
//! picture and sound never depend on it.

use std::path::Path;
use std::time::Duration;

use crate::process::{self, RunOpts};

/// How far ahead to load.
const AHEAD: chrono::TimeDelta = chrono::TimeDelta::hours(6);
/// Load again once less than this is known.
const LOW_MS: i64 = 30 * 60 * 1000;
/// Also at regular intervals otherwise: programmes get rescheduled.
const REFRESH_MS: i64 = 30 * 60 * 1000;
/// Gap between two requests for the same station.
const MIN_GAP_MS: i64 = 2 * 60 * 1000;
const TIMEOUT: Duration = Duration::from_secs(8);
const MAX_BYTES: usize = 1 << 20;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Programme {
    start_ms: i64,
    end_ms: i64,
    title: String,
}

/// Programme of ONE station (the one selected last).
#[derive(Debug, Default)]
pub struct Epg {
    station: String,
    list: Vec<Programme>,
    asked_ms: Option<i64>,
}

impl Epg {
    /// Title of the programme on air now.
    pub fn now(&self, station: &str, now_ms: i64) -> Option<&str> {
        if self.station != station {
            return None;
        }
        self.list
            .iter()
            .find(|p| (p.start_ms..p.end_ms).contains(&now_ms))
            .map(|p| p.title.as_str())
    }

    /// Is a load due? Records the attempt (even a failed one).
    pub fn due(&mut self, station: &str, now_ms: i64) -> bool {
        if self.station != station {
            *self = Epg {
                station: station.to_string(),
                ..Epg::default()
            };
        }
        let known = self.list.iter().map(|p| p.end_ms).max().unwrap_or(0);
        let age = self.asked_ms.map_or(i64::MAX, |t| now_ms - t);
        if age < MIN_GAP_MS || (known - now_ms > LOW_MS && age < REFRESH_MS) {
            return false;
        }
        self.asked_ms = Some(now_ms);
        true
    }

    /// Stores a response; `false` if a different station has been selected in the meantime or
    /// it contains nothing usable.
    pub fn store(&mut self, station: &str, json: &str) -> bool {
        let list = parse(json);
        if self.station != station || list.is_empty() {
            return false;
        }
        self.list = list;
        true
    }
}

fn parse(json: &str) -> Vec<Programme> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(json) else {
        return Vec::new();
    };
    let ms = |v: &serde_json::Value| {
        chrono::DateTime::parse_from_rfc3339(v.as_str()?)
            .ok()
            .map(|t| t.timestamp_millis())
    };
    let nodes = |v: &serde_json::Value| -> Vec<serde_json::Value> {
        v["Nodes"]["Items"].as_array().cloned().unwrap_or_default()
    };
    nodes(&v)
        .iter()
        .flat_map(|channel| nodes(&channel["Content"]))
        .filter_map(|b| {
            let time = &b["Availabilities"][0];
            let title = b["Content"]["Description"]["Title"].as_str()?.trim();
            (!title.is_empty() && title != "Sendepause").then_some(Programme {
                start_ms: ms(&time["AvailabilityStart"])?,
                end_ms: ms(&time["AvailabilityEnd"])?,
                title: title.to_string(),
            })
        })
        .collect()
}

fn url(station: &str, now: chrono::DateTime<chrono::Utc>) -> String {
    let t = |t: chrono::DateTime<chrono::Utc>| t.format("%Y%m%d%H%M").to_string();
    format!(
        "https://services.sg101.prd.sctv.ch/catalog/tv/channels/list/(ids={station};start={};end={};level=normal)",
        t(now),
        t(now + AHEAD)
    )
}

pub async fn fetch(curl: &Path, station: &str) -> Result<String, String> {
    let mut cmd = tokio::process::Command::new(curl);
    // `-g`: the parentheses are part of the address.
    cmd.args(["-sSfg", "--compressed", "--proto", "=https", "-A", "pidash"])
        .args(["--max-time", &TIMEOUT.as_secs().to_string(), "--"])
        .arg(url(station, chrono::Utc::now()));
    process::run(
        cmd,
        RunOpts::new(TIMEOUT + Duration::from_secs(2)).max_output(MAX_BYTES),
    )
    .await
    .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
    .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const T0: i64 = 1_797_912_000_000; // 2026-12-22T04:00:00Z

    /// Structured like the real response (shortened).
    fn answer() -> String {
        let b = |s: &str, e: &str, t: &str| {
            serde_json::json!({"Kind": "Broadcast",
                "Availabilities": [{"AvailabilityStart": s, "AvailabilityEnd": e}],
                "Content": {"Description": {"Title": t}}})
        };
        serde_json::json!({"Nodes": {"Items": [{"Kind": "Channel", "Content": {
        "Description": {"Title": "Das Erste"},
        "Nodes": {"Items": [
            b("2026-12-22T03:45:00Z", "2026-12-22T04:30:00Z", "Echtes Leben"),
            b("2026-12-22T04:30:00Z", "2026-12-22T05:00:00Z", "Tagesschau"),
            b("2026-12-22T05:00:00Z", "2026-12-22T05:30:00Z", "Sendepause"),
            {"Kind": "Broadcast"},
        ]}}}]}})
        .to_string()
    }

    #[test]
    fn current_programme_changes_over_time() {
        let mut e = Epg::default();
        assert!(e.due("25", T0));
        assert!(e.store("25", &answer()));
        assert_eq!(e.now("25", T0), Some("Echtes Leben"));
        assert_eq!(e.now("25", T0 + 30 * 60_000), Some("Tagesschau"));
        assert_eq!(e.now("25", T0 + 65 * 60_000), None, "off air");
        assert_eq!(e.now("55", T0), None, "a different station");
    }

    #[test]
    fn loading_is_rare_and_per_station() {
        let mut e = Epg::default();
        assert!(e.due("25", T0));
        assert!(!e.due("25", T0 + 1000), "failed: not again right away");
        assert!(e.due("25", T0 + MIN_GAP_MS));
        e.store("25", &answer());
        assert!(!e.due("25", T0 + 20 * 60_000), "another 40 min are known");
        assert!(e.due("25", T0 + 31 * 60_000));
        assert!(e.due("55", T0 + 31 * 60_000), "station changed");
        assert!(
            !e.store("25", &answer()),
            "late response for the previous station"
        );
        for bad in ["", "<html>", "{}", "[]"] {
            assert!(!e.store("55", bad), "{bad}");
        }
    }

    #[test]
    fn address_with_time_window() {
        let t = chrono::DateTime::from_timestamp_millis(T0).unwrap();
        assert!(url("25", t).ends_with("(ids=25;start=202612220400;end=202612221000;level=normal)"));
    }
}
