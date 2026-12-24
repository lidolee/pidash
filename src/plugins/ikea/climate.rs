//! Room climate for wall displays: temperature and humidity of the room they hang in.
//!
//! A single background task polls the dirigera daemon every 30 s; wall displays only read
//! that state. They receive it as the event [`EVENT`] of the SSE stream ([`crate::live`]).
//!
//! A wall display is identified by its address ([`crate::request::client_ip`]), not by an
//! ID in the browser, because kiosk browsers lose their profile. If DHCP hands out a new
//! address, the room has to be chosen once more. `/?room=…` tells apart two displays on
//! the same computer.

use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

use super::Ctx;
use crate::bus::LiveEvent;
use crate::db::{self, Db, DbResult};
use crate::live::{OnWall, Wall as Connected};
use crate::process::{self, RunOpts};
use crate::{lights, setup, AppState};

pub(super) const EVENT: &str = "climate";
const KV_KEY: &str = "climate_rooms";
const REFRESH: Duration = Duration::from_secs(30);
/// Older readings no longer count. Generous, because battery-powered sensors rarely report
/// while the climate is steady.
const MAX_AGE_SECS: i64 = 2 * 3600;
/// How long a disconnected wall display without a room stays in the list.
const RECENT: Duration = Duration::from_secs(24 * 3600);

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct RoomClimate {
    pub room: String,
    pub temp_c: Option<f64>,
    pub humidity: Option<f64>,
}

#[derive(Serialize)]
pub(crate) struct WallDto {
    address: IpAddr,
    name: Option<String>,
    room: Option<String>,
    connected: bool,
    temp_c: Option<f64>,
    humidity: Option<f64>,
}

#[derive(Serialize)]
pub(crate) struct ClimateDto {
    rooms: BTreeSet<String>,
    walls: Vec<WallDto>,
}

/// Reading and when it was taken (epoch seconds).
type Measured = Option<(f64, i64)>;

#[derive(Default)]
struct Sensor {
    room: String,
    temp: Measured,
    humidity: Measured,
}

struct Wall {
    open: usize,
    seen: Instant,
}

#[derive(Default)]
struct Inner {
    rooms: BTreeSet<String>,
    /// Sorted by ID: with several sensors in a room, the same one always wins.
    sensors: BTreeMap<String, Sensor>,
    walls: BTreeMap<IpAddr, Wall>,
    names: BTreeMap<IpAddr, String>,
}

#[derive(Default)]
pub struct Climate(Mutex<Inner>);

/// The fields of a device from `lights::devices` that matter here.
#[derive(Deserialize)]
struct Device {
    id: String,
    #[serde(default)]
    room: String,
    source: Option<String>,
    sensor: Option<String>,
    temp_c: Option<f64>,
    humidity: Option<f64>,
    last_seen: Option<String>,
}

pub(crate) fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

fn fresh(m: Measured, now: i64) -> Option<f64> {
    m.filter(|(_, at)| now - at <= MAX_AGE_SECS).map(|(v, _)| v)
}

pub(super) async fn run(state: Ctx) {
    loop {
        if setup::refresh(&state).await.lights() {
            if let Ok(json) = lights::devices(&state).await {
                state.climate.take(&json, now());
            }
        }
        // Even without new data: outdated values have to disappear.
        state.infra.live.publish(LiveEvent::Walls(EVENT));
        tokio::time::sleep(REFRESH).await;
    }
}

/// Address -> room.
fn assigned(db: &Db) -> BTreeMap<IpAddr, String> {
    parse_rooms(db::kv_get(db, KV_KEY))
}

fn parse_rooms(json: Option<String>) -> BTreeMap<IpAddr, String> {
    json.and_then(|j| serde_json::from_str(&j).ok())
        .unwrap_or_default()
}

/// Assigns a room to the wall display (`None` = no room) and tells it right away.
pub(crate) fn assign(state: &AppState, wall: IpAddr, room: Option<String>) -> DbResult<()> {
    db::try_kv_update(&state.db, KV_KEY, |old| {
        let mut rooms = parse_rooms(old);
        match room {
            Some(r) => rooms.insert(wall, r),
            None => rooms.remove(&wall),
        };
        let json = serde_json::to_string(&rooms).unwrap_or_default();
        vec![(KV_KEY.to_string(), json)]
    })?;
    state.infra.live.publish(LiveEvent::Walls(EVENT));
    Ok(())
}

/// Host name for the address without the domain (`getent` asks /etc/hosts and DNS).
async fn host_name(ip: IpAddr) -> Option<String> {
    let mut cmd = tokio::process::Command::new("getent");
    cmd.args(["hosts", &ip.to_string()]);
    let out = process::run(cmd, RunOpts::new(Duration::from_secs(5)))
        .await
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let name = text.split_whitespace().nth(1)?.split('.').next()?;
    (!name.is_empty()).then(|| name.to_string())
}

impl Climate {
    /// The hub was removed: its rooms and readings no longer exist.
    pub(crate) fn forget(&self) {
        let mut g = self.0.lock();
        g.rooms.clear();
        g.sensors.clear();
    }

    /// Takes over a device list. If a value is missing (sensor currently unreachable), the
    /// last one stays until it is too old.
    pub(crate) fn take(&self, json: &str, now: i64) {
        let Ok(list) = serde_json::from_str::<Vec<serde_json::Value>>(json) else {
            return;
        };
        let mut g = self.0.lock();
        g.rooms.clear();
        for d in list
            .into_iter()
            .filter_map(|v| serde_json::from_value::<Device>(v).ok())
        {
            // Rooms of other hubs have no IKEA sensors; their devices name a `source`.
            if !d.room.is_empty() && d.source.is_none() {
                g.rooms.insert(d.room.clone());
            }
            if d.sensor.as_deref() != Some("climate") {
                continue;
            }
            let at = d
                .last_seen
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(&s).ok())
                .map_or(now, |t| t.timestamp().min(now));
            // Out of range: placeholder of a sensor without a reading.
            let temp = d.temp_c.filter(|t| (-50.0..=80.0).contains(t));
            let humidity = d.humidity.filter(|h| (0.0..=100.0).contains(h));
            let s = g.sensors.entry(d.id).or_default();
            s.room = d.room;
            s.temp = temp.map(|v| (v, at)).or(s.temp);
            s.humidity = humidity.map(|v| (v, at)).or(s.humidity);
        }
        g.sensors
            .retain(|_, s| fresh(s.temp, now).or(fresh(s.humidity, now)).is_some());
    }

    fn room(&self, room: &str, now: i64) -> Option<RoomClimate> {
        if room.trim().is_empty() {
            return None;
        }
        let g = self.0.lock();
        let here = || {
            g.sensors
                .values()
                .filter(|s| s.room.eq_ignore_ascii_case(room.trim()))
        };
        let c = RoomClimate {
            room: here().next()?.room.clone(),
            temp_c: here().find_map(|s| fresh(s.temp, now)),
            humidity: here().find_map(|s| fresh(s.humidity, now)),
        };
        (c.temp_c.is_some() || c.humidity.is_some()).then_some(c)
    }

    /// Every room with a current reading, sorted by name.
    pub(crate) fn measured(&self, now: i64) -> Vec<RoomClimate> {
        let rooms: BTreeSet<String> = {
            let g = self.0.lock();
            g.sensors.values().map(|s| s.room.clone()).collect()
        };
        rooms.iter().filter_map(|r| self.room(r, now)).collect()
    }

    fn look_up(self: &Arc<Self>, ip: IpAddr) {
        let me = self.clone();
        tokio::spawn(async move {
            if let Some(name) = host_name(ip).await {
                me.0.lock().names.insert(ip, name);
            }
        });
    }

    /// Room names and wall displays: connected, seen recently or with a room.
    pub(crate) fn list(self: &Arc<Self>, db: &Db) -> ClimateDto {
        let assigned = assigned(db);
        let (rooms, connected, names) = {
            let g = self.0.lock();
            let walls: BTreeMap<IpAddr, bool> = g
                .walls
                .iter()
                .filter(|(_, w)| w.open > 0 || w.seen.elapsed() < RECENT)
                .map(|(ip, w)| (*ip, w.open > 0))
                .collect();
            (g.rooms.clone(), walls, g.names.clone())
        };
        let all: BTreeSet<IpAddr> = connected.keys().chain(assigned.keys()).copied().collect();
        let walls = all
            .into_iter()
            .map(|address| {
                let name = names.get(&address).cloned();
                if name.is_none() {
                    self.look_up(address);
                }
                let room = assigned.get(&address).cloned();
                let climate = room.as_deref().and_then(|r| self.room(r, now()));
                WallDto {
                    address,
                    name,
                    room,
                    connected: connected.get(&address).copied().unwrap_or(false),
                    temp_c: climate.as_ref().and_then(|c| c.temp_c),
                    humidity: climate.and_then(|c| c.humidity),
                }
            })
            .collect();
        ClimateDto { rooms, walls }
    }
}

/// A connected wall display and what it was last sent.
pub(crate) struct Viewer {
    climate: Arc<Climate>,
    db: Db,
    /// `None` = the room is fixed (`fixed`).
    address: Option<IpAddr>,
    /// Room from `/?room=…`; the display is then not listed in the settings.
    fixed: Option<String>,
    sent: Option<RoomClimate>,
}

impl Viewer {
    pub(super) fn new(state: &AppState, climate: Arc<Climate>, wall: &Connected) -> Self {
        let fixed = wall.room.clone();
        let address = fixed.is_none().then_some(wall.address);
        if let Some(ip) = address {
            let mut g = climate.0.lock();
            g.walls
                .retain(|_, w| w.open > 0 || w.seen.elapsed() < RECENT);
            let w = g.walls.entry(ip).or_insert(Wall {
                open: 0,
                seen: Instant::now(),
            });
            w.open += 1;
            drop(g);
            climate.look_up(ip);
        }
        Self {
            climate,
            db: state.db.clone(),
            address,
            fixed,
            sent: None,
        }
    }
}

impl OnWall for Viewer {
    /// `null` = show nothing.
    fn current(&mut self) -> String {
        let room = self
            .fixed
            .clone()
            .or_else(|| assigned(&self.db).remove(&self.address?));
        self.sent = room.and_then(|r| self.climate.room(&r, now()));
        serde_json::to_string(&self.sent).unwrap_or_else(|_| "null".into())
    }

    fn changed(&mut self) -> Option<String> {
        let before = self.sent.clone();
        let json = self.current();
        (self.sent != before).then_some(json)
    }
}

impl Drop for Viewer {
    fn drop(&mut self) {
        let Some(ip) = self.address else { return };
        if let Some(w) = self.climate.0.lock().walls.get_mut(&ip) {
            w.open -= 1;
            w.seen = Instant::now();
        }
    }
}

#[cfg(test)]
mod tests;
