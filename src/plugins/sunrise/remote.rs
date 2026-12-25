//! Remote control of Sunrise TV: channel, programme, seeking, pause, volume.
//!
//! Everything is calculated in air time (epoch seconds), not in player positions. Live, the
//! player counts from [`LIVE_EPOCH`]; in a recording, from [`Channel::pre`] seconds before the
//! programme (both measured on the real player). This way seeking works across programmes and
//! between live and recordings.

use serde::{Deserialize, Serialize};

use super::guide::{valid_id, Channel, Event};
use super::{now_ms, open, Ctx, Recording, Shared, Sunrise};
use crate::error::AppError;

/// 2015-01-01 00:00 UTC.
const LIVE_EPOCH: f64 = 1_420_070_400.0;
/// How far live runs behind reality. The player could get to about 17 s, but not every one gets
/// equally close.
const LIVE_LAG: f64 = 22.0;
/// How far back the live player itself reaches (measured: 42 s behind live).
const LIVE_WINDOW: f64 = 50.0;
/// Time for the page change, so that nothing is missed at the start.
const START_MS: i64 = 2_500;

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Control {
    Pause,
    Play,
    /// The current programme from the beginning.
    Start,
    Live,
    /// Seconds forward (+) or back (-).
    Seek(f64),
    Volume(u8),
}

/// What is on the screen right now.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub(crate) struct Playing {
    channel: Option<String>,
    name: Option<String>,
    title: Option<String>,
    start: Option<i64>,
    end: Option<i64>,
    /// Air time of the picture in epoch seconds.
    time: Option<i64>,
    live: bool,
}

/// `(channel, programme)` from the address of the player page.
fn target(path: &str) -> Option<(&str, Option<&str>)> {
    let mut parts = path.split('/');
    match parts.find(|p| matches!(*p, "linearplayer" | "replay"))? {
        "replay" => Some((parts.next()?, Some(parts.next()?))),
        _ => Some((parts.next()?, None)),
    }
}

/// Like `encodeURIComponent`; an empty title would result in a different address.
fn encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.trim().bytes().take(120) {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    if out.is_empty() {
        out.push('-');
    }
    out
}

/// Latest common position of the live page `path` at time `at`; `None` = recording.
pub(super) fn live_edge(path: &str, at: i64) -> Option<f64> {
    let (_, None) = target(path)? else {
        return None;
    };
    Some(at as f64 / 1000.0 - LIVE_LAG - LIVE_EPOCH)
}

fn live_path(c: &Channel) -> String {
    format!("/de/home/linearplayer/{}/{}", c.id, encode(&c.name))
}
fn replay_path(c: &Channel, e: &Event) -> String {
    format!(
        "/de/home/replay/{}/{}/{}/null",
        c.id,
        e.id,
        encode(&e.title)
    )
}

impl Sunrise {
    /// Remembers the recording that is on. If the guide does not have it: its start as remembered.
    pub(super) fn recording_to_load(&self) -> Option<i64> {
        let path = self.shared().path?;
        let (channel, Some(id)) = target(&path)? else {
            return None;
        };
        let found = self.guide.find(channel, id);
        let mut inner = self.inner.lock();
        let Some(e) = found else {
            let known = inner.recording.as_ref().filter(|r| r.event == id);
            return known.map(|r| r.start);
        };
        let (event, start) = (e.id, e.start);
        inner.recording = Some(Recording { event, start });
        None
    }
}

impl Shared {
    pub(super) fn pos_at(&self, now: i64) -> Option<f64> {
        let run = if self.paused { 0 } else { now - self.at };
        Some(self.pos? + run as f64 / 1000.0)
    }
}

/// Air time of a state; `None` while the position or the programme is unknown.
fn air_time(state: &Ctx, s: &Shared, now: i64) -> Option<f64> {
    let pos = s.pos_at(now)?;
    match target(s.path.as_deref()?)? {
        (_, None) => Some(pos + LIVE_EPOCH),
        (ch, Some(id)) => {
            let guide = &state.sunrise.guide;
            let pre = guide.channel(&state.db, ch)?.pre as f64;
            Some(guide.find(ch, id)?.start as f64 + pos - pre)
        }
    }
}

pub(crate) fn playing(state: &Ctx) -> Playing {
    let now = now_ms();
    let s = state.sunrise.shared();
    let Some((ch, id)) = s.path.as_deref().and_then(target) else {
        return Playing::default();
    };
    let guide = &state.sunrise.guide;
    let time = air_time(state, &s, now);
    let event = match id {
        Some(id) => guide.find(ch, id),
        None => guide.at(ch, time.map_or(now / 1000, |t| t as i64)),
    };
    Playing {
        channel: Some(ch.to_string()),
        name: guide.channel(&state.db, ch).map(|c| c.name),
        title: event
            .as_ref()
            .map(|e| e.title.clone())
            .filter(|t| !t.is_empty()),
        start: event.as_ref().map(|e| e.start),
        end: event.map(|e| e.end),
        time: time.map(|t| t as i64),
        live: id.is_none() && time.is_none_or(|t| now as f64 / 1000.0 - t < LIVE_LAG + 8.0),
    }
}

fn channel(state: &Ctx, id: &str) -> Result<Channel, AppError> {
    valid_id(id)
        .then(|| state.sunrise.guide.channel(&state.db, id))
        .flatten()
        .ok_or_else(|| AppError::NotFound("Unknown Sunrise TV channel".into()))
}

/// Shows a channel (live) or one of its programmes; opens Sunrise TV if it is closed.
pub(crate) async fn play(state: &Ctx, id: &str, event: Option<&str>) -> Result<(), AppError> {
    let c = channel(state, id)?;
    let now = now_ms();
    let e = match event {
        None => None,
        Some(e) => {
            let guide = &state.sunrise.guide;
            let e = guide
                .find(id, e)
                .filter(|e| e.start < now / 1000)
                .ok_or_else(|| AppError::NotFound("This programme is not available".into()))?;
            Some(e)
        }
    };
    if state.sunrise.opened().is_none() {
        open(state)?;
    }
    match e {
        Some(e) => at_event(state, &c, &e, e.start as f64),
        None => state.sunrise.command(live_path(&c), false, None, now_ms()),
    }
    Ok(())
}

fn at_event(state: &Ctx, c: &Channel, e: &Event, t: f64) {
    let pos = (c.pre as f64 + t - e.start as f64).max(0.0);
    let sunrise = &state.sunrise;
    let path = replay_path(c, e);
    // The same recording: no page change, so no time needed for one.
    let same = sunrise.shared().path.as_deref().and_then(target) == target(&path);
    let at = now_ms() + if same { 0 } else { START_MS };
    sunrise.command(path, false, Some(pos), at);
}

/// Loads the programme around `t`. `false` = a newer command has arrived, this one is dropped.
async fn ready(state: &Ctx, t: f64, rev: u64) -> bool {
    let sunrise = &state.sunrise;
    sunrise.guide.ensure(t as i64, now_ms() / 1000).await;
    sunrise.shared().rev == rev && sunrise.opened().is_some()
}

/// Jumps to `t`: live, within the live window, or in the recording of the programme back then.
async fn go(state: &Ctx, c: &Channel, t: f64, live_now: bool, rev: u64) -> Result<(), AppError> {
    let now = now_ms();
    let behind = now as f64 / 1000.0 - t;
    let sunrise = &state.sunrise;
    if behind <= LIVE_LAG && !live_now {
        sunrise.command(live_path(c), false, None, now);
        return Ok(());
    }
    if behind <= LIVE_LAG || (live_now && behind <= LIVE_WINDOW) {
        let t = t.min(now as f64 / 1000.0 - LIVE_LAG);
        sunrise.command(live_path(c), false, Some(t - LIVE_EPOCH), now);
        return Ok(());
    }
    if !ready(state, t, rev).await {
        return Ok(());
    }
    let e = sunrise
        .guide
        .at(&c.id, t as i64)
        .ok_or_else(|| AppError::Unavailable("No recording at this point".into()))?;
    at_event(state, c, &e, t);
    Ok(())
}

pub(crate) async fn control(state: &Ctx, what: Control) -> Result<(), AppError> {
    let sunrise = &state.sunrise;
    let closed = || AppError::Conflict("Sunrise TV is not playing".into());
    if let Control::Volume(v) = what {
        sunrise.set_volume(v.min(100));
        return Ok(());
    }
    // "−10 min" twice in quick succession: the second one counts from the result of the first.
    let _one = sunrise.seeking.lock().await;
    let now = now_ms();
    let s = sunrise.shared();
    let path = s
        .path
        .clone()
        .filter(|_| sunrise.opened().is_some())
        .ok_or_else(closed)?;
    let (id, event) = target(&path).ok_or_else(closed)?;
    let is_live = event.is_none();
    match what {
        Control::Pause | Control::Play => {
            let paused = matches!(what, Control::Pause);
            // Paused for longer than the live player reaches back: continue in the recording.
            if let (false, true, Some(t)) = (paused, is_live, air_time(state, &s, now)) {
                if now as f64 / 1000.0 - t > LIVE_WINDOW {
                    let c = channel(state, id)?;
                    return go(state, &c, t, true, s.rev).await;
                }
            }
            sunrise.command(path.clone(), paused, s.pos_at(now), now);
            return Ok(());
        }
        Control::Live => {
            let c = channel(state, id)?;
            return go(state, &c, now as f64 / 1000.0, is_live, s.rev).await;
        }
        _ => {}
    }
    let t = match air_time(state, &s, now) {
        Some(t) => t,
        // A programme PiDash does not know (chosen on the wall display): only seek within it.
        None => match (what, s.pos_at(now)) {
            (Control::Seek(by), Some(pos)) => {
                sunrise.command(path.clone(), false, Some((pos + by).max(0.0)), now);
                return Ok(());
            }
            _ => {
                return Err(AppError::Conflict(
                    "Please wait until the picture is there".into(),
                ))
            }
        },
    };
    let c = channel(state, id)?;
    if let Control::Seek(by) = what {
        return go(state, &c, t + by.clamp(-86_400.0, 86_400.0), is_live, s.rev).await;
    }
    if !ready(state, t, s.rev).await {
        return Ok(());
    }
    let e = sunrise
        .guide
        .at(id, t as i64)
        .ok_or_else(|| AppError::Unavailable("No programme data for this channel".into()))?;
    at_event(state, &c, &e, e.start as f64);
    Ok(())
}

/// When a recording is over, the next programme (or live) continues.
pub(crate) async fn advance(state: &Ctx) {
    let now = now_ms();
    let s = state.sunrise.shared();
    let Some((ch, Some(id))) = s.path.as_deref().and_then(target) else {
        return;
    };
    let guide = &state.sunrise.guide;
    let (Some(t), Some(e), false) = (air_time(state, &s, now), guide.find(ch, id), s.paused) else {
        return;
    };
    if t < e.end as f64 {
        return;
    }
    if let Some(c) = guide.channel(&state.db, ch) {
        // Without programme data for what follows, the player stays at the end of the
        // recording.
        let _ = go(state, &c, e.end as f64 + 0.5, false, s.rev).await;
    }
}

#[cfg(test)]
mod tests;
