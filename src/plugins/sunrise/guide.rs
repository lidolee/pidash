//! Channels and programme of Sunrise TV.
//!
//! The channel list is reported by a wall display (extensions/sunrise-tv): it depends on the region of
//! the internet connection, which only the page there knows. PiDash fetches the programme
//! itself; Sunrise serves it without a login, in segments of six hours for all channels.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

use crate::db::{self, Db};
use crate::error::AppError;
use crate::process;

const KV: &str = "sunrise_channels";
const MAX_CHANNELS: usize = 2000;
const SEGMENT: i64 = 6 * 3600;
/// Seven days plus the present; each segment is under 1 MB.
const MAX_SEGMENTS: usize = 32;
/// The current programme changes (sports, special broadcasts), the past hardly ever.
const FRESH_NOW: Duration = Duration::from_secs(20 * 60);
const FRESH_PAST: Duration = Duration::from_secs(12 * 3600);
const RETRY: Duration = Duration::from_secs(60);
const MAX_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Channel {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub number: u32,
    /// The recording starts this many seconds before the programme.
    #[serde(default)]
    pub pre: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub(crate) struct Event {
    pub id: String,
    pub title: String,
    /// Epoch seconds.
    pub start: i64,
    pub end: i64,
}

type Programme = HashMap<String, Vec<Event>>;

struct Segment {
    tried: Instant,
    ok: bool,
    events: Arc<Programme>,
}

#[derive(Default)]
pub(crate) struct Guide {
    channels: Mutex<Option<Arc<Vec<Channel>>>>,
    segments: Mutex<HashMap<i64, Segment>>,
    /// One fetch after the other: two views do not load the same thing twice.
    fetching: tokio::sync::Mutex<()>,
}

fn segment_of(t: i64) -> i64 {
    t - t.rem_euclid(SEGMENT)
}

/// Ids end up in addresses of the player page.
pub(crate) fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 32
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

impl Guide {
    pub fn channels(&self, db: &Db) -> Arc<Vec<Channel>> {
        self.channels
            .lock()
            .get_or_insert_with(|| {
                let list = db::kv_get(db, KV).and_then(|s| serde_json::from_str(&s).ok());
                Arc::new(list.unwrap_or_default())
            })
            .clone()
    }

    pub fn channel(&self, db: &Db, id: &str) -> Option<Channel> {
        self.channels(db).iter().find(|c| c.id == id).cloned()
    }

    pub fn set_channels(&self, db: &Db, mut list: Vec<Channel>) -> Result<(), AppError> {
        list.retain(|c| valid_id(&c.id) && !c.name.trim().is_empty() && c.name.len() <= 200);
        if list.is_empty() || list.len() > MAX_CHANNELS {
            return Err(AppError::BadRequest("Not a channel list".into()));
        }
        list.sort_by_key(|c| (c.number == 0, c.number));
        if *self.channels(db) == list {
            return Ok(());
        }
        if let Ok(json) = serde_json::to_string(&list) {
            db::kv_set(db, KV, &json);
        }
        *self.channels.lock() = Some(Arc::new(list));
        Ok(())
    }

    fn cached(&self, seg: i64) -> Option<Arc<Programme>> {
        self.segments.lock().get(&seg).map(|s| s.events.clone())
    }

    /// Loads the segment around `t` if it is missing or old. If the fetch fails, the last
    /// version stays.
    pub async fn ensure(&self, t: i64, now: i64) {
        let seg = segment_of(t);
        let fresh = || {
            self.segments.lock().get(&seg).is_some_and(|s| {
                s.tried.elapsed()
                    < match s.ok {
                        false => RETRY,
                        true if seg + SEGMENT < now => FRESH_PAST,
                        true => FRESH_NOW,
                    }
            })
        };
        if fresh() {
            return;
        }
        let _one = self.fetching.lock().await;
        if fresh() {
            return;
        }
        let got = fetch(seg).await;
        if let Err(e) = &got {
            tracing::warn!(error = %e, "Sunrise TV: programme not loaded");
        }
        let mut g = self.segments.lock();
        let ok = got.is_ok();
        let events = match got {
            Ok(p) => Arc::new(p),
            Err(_) => g.get(&seg).map(|s| s.events.clone()).unwrap_or_default(),
        };
        if g.len() >= MAX_SEGMENTS && !g.contains_key(&seg) {
            if let Some(old) = g.iter().min_by_key(|(_, s)| s.tried).map(|(k, _)| *k) {
                g.remove(&old);
            }
        }
        let tried = Instant::now();
        g.insert(seg, Segment { tried, ok, events });
    }

    /// What was on `channel` around `t`, from memory only.
    pub fn at(&self, channel: &str, t: i64) -> Option<Event> {
        self.cached(segment_of(t))?
            .get(channel)?
            .iter()
            .find(|e| (e.start..e.end).contains(&t))
            .cloned()
    }

    /// A programme by id, from memory only.
    pub fn find(&self, channel: &str, id: &str) -> Option<Event> {
        self.segments
            .lock()
            .values()
            .filter_map(|s| s.events.get(channel))
            .flatten()
            .find(|e| e.id == id)
            .cloned()
    }

    /// Everything on `channel` that starts in `from..to`.
    pub async fn between(&self, channel: &str, from: i64, to: i64, now: i64) -> Vec<Event> {
        let mut out: Vec<Event> = Vec::new();
        let mut seg = segment_of(from);
        while seg < to {
            self.ensure(seg, now).await;
            for e in self
                .cached(seg)
                .iter()
                .filter_map(|p| p.get(channel))
                .flatten()
            {
                if (from..to).contains(&e.start) && !out.iter().any(|o| o.id == e.id) {
                    out.push(e.clone());
                }
            }
            seg += SEGMENT;
        }
        out.sort_by_key(|e| e.start);
        out
    }

    #[cfg(test)]
    pub fn put(&self, t: i64, json: &str) {
        let events = Arc::new(parse(json).unwrap());
        let tried = Instant::now();
        let ok = true;
        self.segments
            .lock()
            .insert(segment_of(t), Segment { tried, ok, events });
    }
}

fn parse(json: &str) -> Result<Programme, String> {
    #[derive(Deserialize)]
    struct Answer {
        entries: Vec<Entry>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Entry {
        channel_id: String,
        #[serde(default)]
        events: Vec<Raw>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Raw {
        id: Option<String>,
        title: Option<String>,
        start_time: Option<i64>,
        end_time: Option<i64>,
    }
    let a: Answer = serde_json::from_str(json).map_err(|e| e.to_string())?;
    Ok(a.entries
        .into_iter()
        .map(|c| {
            let events = c.events.into_iter().filter_map(|e| {
                let (start, end) = (e.start_time?, e.end_time?);
                Some(Event {
                    id: e.id.filter(|i| !i.is_empty() && !i.contains('/'))?,
                    title: e.title.unwrap_or_default().trim().to_string(),
                    start,
                    end,
                })
                .filter(|e| e.end > e.start)
            });
            (c.channel_id, events.collect())
        })
        .collect())
}

fn url(seg: i64) -> Option<String> {
    let t = chrono::DateTime::from_timestamp(seg, 0)?;
    Some(format!(
        "https://staticqbr-prod-ch.gnp.cloud.sunrisetv.ch/eng/web/epg-service-lite/ch/de/events/segments/{}",
        t.format("%Y%m%d%H%M%S")
    ))
}

async fn fetch(seg: i64) -> Result<Programme, String> {
    let url = url(seg).ok_or("time outside the calendar")?;
    let args = [
        "-f",
        "--compressed",
        "--proto",
        "=https",
        "-A",
        "pidash",
        &url,
    ];
    let out = process::curl("curl", &args, None, 15, MAX_BYTES)
        .await
        .map_err(|e| e.to_string())?;
    parse(&String::from_utf8_lossy(&out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_programme_and_skips_gaps() {
        let p = parse(
            r#"{"entries":[{"channelId":"SV1","events":[
                {"id":"crid:a,imi:1","title":" Tagesschau ","startTime":100,"endTime":200},
                {"id":"x/y","title":"foreign","startTime":200,"endTime":300},
                {"title":"without id","startTime":300,"endTime":400}]},{"channelId":"SV2"}]}"#,
        )
        .unwrap();
        assert_eq!(p["SV1"].len(), 1);
        assert_eq!(p["SV1"][0].title, "Tagesschau");
        assert!(p["SV2"].is_empty());
        assert!(parse("<html>").is_err());
    }

    #[test]
    fn segments_start_every_six_hours_utc() {
        assert!(url(segment_of(1_797_990_000))
            .unwrap()
            .ends_with("/20261223000000"));
        assert!(url(segment_of(1_797_983_999))
            .unwrap()
            .ends_with("/20261222180000"));
    }
}
